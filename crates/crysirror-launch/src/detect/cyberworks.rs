// SPDX-License-Identifier: MPL-2.0
//! Cyberworks Win32 multi-volume scenarios. Plain numeric names are ambiguous,
//! so require the typed a0 directory entry and validate its complete syntax.
mod paths;
mod settings;
use super::cyberworks_legacy::{FAMILIES, Pair, ensure_unique_volumes, parts, script_candidate};
use super::*;
use crate::source_path::SourceFile;
use crysirror_core::{service::AssetReader, state::ClientId};
use crysirror_resource::{DecodeContext, DependencyResolver, io::read_all};
use std::sync::Arc;

const FORMAT: &str = "cyberworks/dat";
struct Volume(Vec<(String, Arc<dyn AssetReader>)>);
impl DependencyResolver for Volume {
    fn open(&self, path: &str) -> Result<Arc<dyn AssetReader>> {
        self.0
            .iter()
            .find(|(name, _)| name == path)
            .map(|(_, reader)| reader.clone())
            .context("unexpected Cyberworks volume")
    }
}

#[derive(Default)]
struct Catalog {
    legacy_vm: bool,
    ciphered_text: bool,
    unavailable_effects: Vec<u32>,
    banks: std::collections::BTreeMap<String, Vec<u32>>,
    music_loops: Vec<[u32; 2]>,
    layers: Vec<u32>,
    masked_orders: Vec<i32>,
    panels: Vec<u32>,
    gallery: Option<u32>,
    curves: Vec<u32>,
    timelines: Vec<u32>,
    callback_args: Vec<[i32; 2]>,
    script_paths: std::collections::BTreeMap<i32, String>,
}
const CURRENT: Pair = ("Arc01.dat", "Arc04.dat");

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Script,
    Audio,
    Pictures,
    Movies,
}
fn media_role(
    archive: &dyn crysirror_resource::Archive,
    cx: &DecodeContext,
    probe_signature: bool,
) -> Result<Option<Role>> {
    let entries = archive.entries();
    let Some(first) = entries.first() else {
        return Ok(None);
    };
    // Don't infer a role from one extension in a mixed or untyped index.
    let class = |e: &crysirror_resource::ArchiveEntry| {
        let id = e.metadata["file_id"].as_u64()?;
        match e.metadata["native_type"].as_str()? {
            "w" | "w0" | "u0" | "j" | "j0" | "k" | "k0" | "h0" | "i0"
                if e.path == format!("{id}.dat") =>
            {
                Some(Role::Audio)
            }
            "c0" if e.path == format!("{id}.dat") => Some(Role::Pictures),
            "y0" if e.path == format!("{id}.dat") => Some(Role::Movies),
            "b" | "b0" | "n0" | "o0" if e.path == format!("{id}.png") => Some(Role::Pictures),
            _ => None,
        }
    };
    let Some(role) = class(first) else {
        return Ok(None);
    };
    if !entries.iter().all(|e| class(e) == Some(role)) {
        return Ok(None);
    }
    // In the standard layout the pair already fixes the role. Preserve the
    // normal streaming decoder and defer payload I/O until playback.
    let mut payload = entries.iter().filter(|e| {
        matches!(
            e.metadata["native_type"].as_str(),
            Some("b" | "b0" | "n0" | "o0" | "w" | "w0" | "j" | "j0" | "k" | "k0" | "u0" | "y0")
        )
    });
    if !probe_signature {
        return Ok(payload.next().map(|_| role));
    }
    // Single damaged or deleted members do not decide the role.
    let known = payload.take(16).any(|e| {
        let mut header = [0; 12];
        let read = archive.open(e.id, cx).and_then(|source| {
            crysirror_resource::io::read_exact_at(source.as_ref(), 0, &mut header)
        });
        read.is_ok()
            && match role {
                Role::Audio => {
                    header.starts_with(b"OggS")
                        || header.starts_with(b"\x30\x26\xb2\x75")
                        || (header.starts_with(b"RIFF") && &header[8..] == b"WAVE")
                }
                Role::Pictures => header.starts_with(b"\x89PNG\r\n\x1a\n"),
                Role::Movies | Role::Script => false,
            }
    });
    Ok(known.then_some(role))
}

fn survey(
    dir: &SourcePath,
    index: &str,
    data: &[&str],
    role: Role,
    early: bool,
) -> Result<Option<(Value, Catalog)>> {
    let root = dir.canonicalize()?;
    let open = |name: &str| -> Result<Arc<dyn AssetReader>> {
        let path = dir.join(name).canonicalize()?;
        ensure!(
            path.starts_with(&root) && path.is_file(),
            "invalid Cyberworks volume path"
        );
        Ok(SourceFile::open(path)?.into_reader())
    };
    let mut cx = DecodeContext::new(ClientId(1));
    cx.source_name = Some(index.to_owned());
    let mut files = Vec::new();
    for name in data {
        files.push(((*name).to_owned(), open(name)?));
    }
    let mut config = json!({"data_files":data});
    // The readers look up the audio cipher text and the drawing interface in
    // the game program.
    if role != Role::Script {
        config["ordinary_media"] = json!(true);
        let programs: Vec<_> = listing(dir)?
            .into_iter()
            .filter(|name| {
                name.rsplit_once('.')
                    .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("exe"))
                    && dir.join(name).is_file()
            })
            .collect();
        config["programs"] = json!(programs);
    }
    for name in config["programs"].as_array().into_iter().flatten() {
        if let Some(name) = name.as_str()
            && let Ok(program) = open(name)
        {
            files.push((name.to_owned(), program));
        }
    }
    cx.resolver = Some(Arc::new(Volume(files)));
    cx.parameters.insert(FORMAT.into(), config.clone());
    let fmt = crysirror_formats_arc::legacy_archive(FORMAT)
        .context("missing Cyberworks archive reader")?;
    let file = open(index)?;
    // Several unrelated engines use the same generic filenames.
    let script = role == Role::Script;
    let archive = match fmt.open(file, &cx) {
        Ok(archive) => archive,
        Err(_) if script => return Ok(None),
        Err(error) => return Err(error),
    };
    if !script && media_role(archive.as_ref(), &cx, early)? != Some(role) {
        return Ok(None);
    }
    let mut catalog = Catalog::default();
    // The mixed directories number resources inside each type, while old
    // single-purpose archives and explicit projects address a file ID directly.
    if !script {
        let entries = archive.entries();
        let mixed = entries.iter().any(|e| {
            matches!(
                e.metadata["native_type"].as_str(),
                Some("n0" | "o0" | "c0" | "j" | "j0" | "k" | "k0" | "u0" | "y0")
            )
        });
        if mixed {
            if role == Role::Audio {
                for key in ["voice", "effects", "music"] {
                    catalog.banks.insert(key.to_owned(), Vec::new());
                }
            }
            for e in entries {
                let bank = match e.metadata["native_type"].as_str() {
                    Some("b" | "b0") => "pictures",
                    Some("c0") => "sprites",
                    Some("j" | "j0") => "voice",
                    Some("k" | "k0") => "effects",
                    Some("u0") => "music",
                    Some("y0") => "layer_movies",
                    _ => continue,
                };
                let id =
                    u32::try_from(e.metadata["file_id"].as_u64().context("missing media ID")?)?;
                if bank == "effects" && e.metadata["unsupported_audio"] == true {
                    catalog.unavailable_effects.push(id);
                }
                if bank == "music" {
                    let frame = |n: usize| e.metadata["loop"][n].as_u64().unwrap_or(0) as u32;
                    catalog.music_loops.push([frame(0), frame(1)]);
                }
                catalog.banks.entry(bank.into()).or_default().push(id);
            }
        }
    }
    if script {
        let Some(start) = archive
            .entries()
            .iter()
            .find(|e| e.path == "0.dat" && e.metadata["native_type"] == "a0")
        else {
            return Ok(None);
        };
        let bytes = read_all(archive.open(start.id, &cx)?.as_ref(), 8 << 20)?;
        // A typed M stream can contain unreachable title-specific opcodes.
        // Validate its structure now and reject unsupported calls at dispatch.
        catalog.legacy_vm = crysirror_cyberworks::recognizes_startup_2005(&bytes, |scene| {
            let name = format!("{scene}.dat");
            let target = archive
                .entries()
                .iter()
                .find(|entry| entry.path == name && entry.metadata["native_type"] == "a0")?;
            read_all(archive.open(target.id, &cx).ok()?.as_ref(), 8 << 20).ok()
        });
        if !catalog.legacy_vm {
            if matches!(bytes.get(4..7), Some(b"M#N" | b"M$N" | b"MLN")) {
                crysirror_cyberworks::validate_scenario(&bytes)
                    .context("unsupported Cyberworks command stream")?;
            } else if bytes.get(4) != Some(&b'S')
                || !crysirror_cyberworks::recognizes_scenario(&bytes)
                    .context("unsupported Cyberworks command stream")?
            {
                return Ok(None);
            }
        }

        if !catalog.legacy_vm {
            // Short strings can be valid text in both forms. A few scenes
            // with dialogue settle it for the whole title.
            let mut votes = 0i32;
            for e in archive.entries() {
                if e.metadata["native_type"] != "a0" {
                    continue;
                }
                let scene = archive.open(e.id, &cx);
                if let Ok(bytes) = scene.and_then(|s| read_all(s.as_ref(), 8 << 20)) {
                    votes += crysirror_cyberworks::scenario_text_votes(&bytes).unwrap_or(0);
                }
                if votes.abs() >= 16 {
                    break;
                }
            }
            catalog.ciphered_text = votes > 0;
        }
        let mut gallery = archive
            .entries()
            .iter()
            .filter(|e| e.metadata["native_type"] == "x0");
        if let (Some(e), None) = (gallery.next(), gallery.next()) {
            catalog.gallery = e.metadata["file_id"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok());
        }
        for e in archive.entries() {
            let ids = match e.metadata["native_type"].as_str() {
                // 421103 appends these records in directory order. Their
                // physical order, unlike f0/e0 IDs, determines the offsets.
                Some("v0") => {
                    let raw = read_all(archive.open(e.id, &cx)?.as_ref(), 4 + 8 * 65536)?;
                    let rows = crysirror_cyberworks::callback_args(&raw)?;
                    ensure!(
                        rows.len() <= 65536 - catalog.callback_args.len(),
                        "Cyberworks callback argument limit"
                    );
                    catalog.callback_args.extend(rows);
                    continue;
                }
                Some("l0") => {
                    let bytes = read_all(archive.open(e.id, &cx)?.as_ref(), 64 << 10)?;
                    catalog.masked_orders = crysirror_cyberworks::masked_orders(&bytes)?;
                    continue;
                }
                Some("a0") => {
                    ensure!(
                        catalog.script_paths.len() < 65536,
                        "Cyberworks scenario count limit"
                    );
                    let id = i32::try_from(
                        e.metadata["file_id"]
                            .as_u64()
                            .context("invalid scenario number")?,
                    )?;
                    ensure!(e.path == format!("{id}.dat"), "invalid scenario path");
                    ensure!(
                        catalog
                            .script_paths
                            .insert(id, format!("cyber-scripts/{}", e.path))
                            .is_none(),
                        "duplicate scenario ID"
                    );
                    continue;
                }
                Some("e0") => &mut catalog.panels,
                Some("f0") => &mut catalog.layers,
                Some("r0") => &mut catalog.curves,
                Some("m0") => &mut catalog.timelines,
                _ => continue,
            };
            ids.push(u32::try_from(
                e.metadata["file_id"]
                    .as_u64()
                    .context("invalid resource index")?,
            )?);
        }
        catalog.layers.sort_unstable();
        catalog.panels.sort_unstable();
        catalog.curves.sort_unstable();
        catalog.timelines.sort_unstable();
    }
    Ok(Some((json!({"parameters":{(FORMAT):config}}), catalog)))
}

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let mut selected = None;
    let mut primary_error = None;
    // Keep the primary installation layout intact. Other names describe
    // companion pairs only. Establish the role from the directory contents,
    // then resolve all companions within the same family.
    let candidates = std::iter::once((CURRENT, None)).chain(
        FAMILIES
            .iter()
            .flat_map(|&family| family.iter().map(move |&pair| (pair, Some(family)))),
    );
    for ((toc, data), family) in candidates {
        if !script_candidate(toc) {
            continue;
        }
        let Some(index) = find(names, toc) else {
            continue;
        };
        let Some(data_files) = parts(names, data) else {
            continue;
        };
        match survey(dir, index, &data_files, Role::Script, family.is_some()) {
            Ok(Some((profile, catalog))) => {
                ensure!(selected.is_none(), "ambiguous Cyberworks scenario volumes");
                let mut used = data_files;
                used.push(index.as_str());
                ensure_unique_volumes(names, &used)?;
                if family.is_none() {
                    // Arc01 can also index Arc03. Never pick a body by search
                    // order when both decode as complete startup scripts.
                    if let Some(other) = parts(names, "Arc03.dat") {
                        ensure!(
                            !matches!(survey(dir, index, &other, Role::Script, true), Ok(Some(_))),
                            "ambiguous Cyberworks scenario volumes"
                        );
                    }
                    selected = Some((index, profile, catalog, family));
                    break;
                }
                selected = Some((index, profile, catalog, family));
            }
            Err(error) if family.is_none() => primary_error = Some(error),
            _ => {}
        }
    }
    let Some((index, profile, catalog, family)) = selected else {
        if let Some(error) = primary_error {
            return Err(error);
        }
        return Ok(None);
    };
    let Catalog {
        legacy_vm,
        ciphered_text,
        mut banks,
        mut music_loops,
        mut unavailable_effects,
        layers,
        masked_orders,
        panels,
        gallery,
        curves,
        timelines,
        callback_args,
        script_paths,
    } = catalog;
    let mount = |source: &String, target: &str| ArchiveMount {
        source: source.clone(),
        target: target.into(),
        fallback: false,
        options: json!({"format":FORMAT,"profile":target}),
    };
    let scripts = "cyber-scripts";
    let mut mounts = vec![mount(index, scripts)];
    let mut profiles = std::collections::BTreeMap::from([(scripts.to_owned(), profile)]);
    // The scenario has identified the engine. Keep media errors available to
    // the command that needs the volume, even when another volume works.
    let mut media = |root: &'static str, role: Role, normal: Pair| {
        let mut selected = None;
        let mut failure = None;
        let early = family.is_some();
        let candidates = match family {
            Some(pairs) => pairs,
            None => std::slice::from_ref(&normal),
        };
        for &(toc, data) in candidates {
            if toc.eq_ignore_ascii_case(index) {
                continue;
            }
            let (source, parts) = match (find(names, toc), parts(names, data)) {
                (Some(source), Some(parts)) => (source, parts),
                _ if early => continue,
                (None, None) => return (None, None),
                (None, Some(_)) => return (None, Some(format!("missing {toc}"))),
                (Some(_), None) => return (None, Some(format!("missing {data}"))),
            };
            match survey(dir, source, &parts, role, early) {
                Ok(Some((profile, catalog))) => {
                    if selected.is_some() {
                        return (None, Some(format!("ambiguous {root} volumes")));
                    }
                    let mut used = parts;
                    used.push(source.as_str());
                    if let Err(err) = ensure_unique_volumes(names, &used) {
                        return (None, Some(err.to_string()));
                    }
                    selected = Some((source, profile, catalog));
                }
                Ok(None) => (),
                Err(error) => {
                    let reason = format!("{source} ({}): {error:#}", parts.join(", "));
                    log::warn!("cannot mount Cyberworks {reason}");
                    if !early {
                        failure = Some(reason);
                    }
                }
            }
        }
        if let Some((source, profile, catalog)) = selected {
            banks.extend(catalog.banks);
            music_loops.extend(catalog.music_loops);
            unavailable_effects.extend(catalog.unavailable_effects);
            mounts.push(mount(source, root));
            profiles.insert(root.to_owned(), profile);
            (Some(root), None)
        } else {
            (None, failure)
        }
    };
    let (audio, audio_error) = media("cyber-audio", Role::Audio, ("Arc03.dat", "Arc06.dat"));
    // M#32, M#112 and M#164 can address images even without f0 or x0.
    let (pictures, picture_error) =
        media("cyber-pictures", Role::Pictures, ("Arc02.dat", "Arc05.dat"));
    // Looping movies shown by layers (Tngg.exe 475ED0, bank 3).
    let layer_movies = "cyber-movies";
    if family.is_none()
        && let (_, Some(error)) = media(layer_movies, Role::Movies, ("Arc07.dat", "Arc08.dat"))
    {
        log::warn!("Cyberworks layer movies unavailable: {error}");
    }
    let layer_movies: Vec<_> = banks
        .remove("layer_movies")
        .unwrap_or_default()
        .into_iter()
        .map(|id| format!("{layer_movies}/{id}.dat"))
        .collect();
    // Read path records separately even if packed audio cannot be mounted.
    let paths::Paths { music, mut movies } = if family.is_none() {
        paths::survey_paths(dir, names).unwrap_or_else(|error| {
            log::warn!("cannot read Cyberworks external media paths: {error:#}");
            paths::Paths::default()
        })
    } else {
        paths::Paths::default()
    };
    if movies.is_empty()
        && !legacy_vm
        && let Some(media) = find(names, "media")
    {
        let folder = dir.join(media);
        if folder.is_dir() && folder.canonicalize()?.starts_with(dir.canonicalize()?) {
            let files = listing(&folder)?;
            if let Some(op) = find(&files, "op.wmv")
                && folder.join(op).is_file()
                && folder
                    .join(op)
                    .canonicalize()?
                    .starts_with(dir.canonicalize()?)
            {
                movies.push(format!("{media}/{op}"));
            }
        }
    }
    // 2005 SetRect / AdjustWindowRect at 403D20. 2018 uses a 16:9 canvas.
    let sprites = banks.remove("sprites").unwrap_or_default();
    let settings = if family.is_none() {
        settings::load(dir, names).unwrap_or_else(|e| {
            log::warn!("cannot read Cyberworks project settings: {e:#}");
            settings::Settings::default()
        })
    } else {
        settings::Settings::default()
    };
    let size = settings
        .size
        .unwrap_or(if legacy_vm { [800, 600] } else { [1280, 720] });
    Ok(Some(Plan {
        engine: "Cyberworks",
        project: project(
            name,
            size,
            "cyberworks",
            json!({
                "variable_banks":settings.banks, "message_layout":settings.message,
                "ciphered_text":ciphered_text,
                "media_ids":banks, "music_loops":music_loops, "sprites":sprites, "unavailable_effects":unavailable_effects,
                "profile":(if legacy_vm { "2005" } else { "2018" }), "music_paths":music,
                "scripts": scripts, "script_paths": script_paths, "movies": movies, "layer_movies": layer_movies, "layers": layers, "masked_orders": masked_orders,
                "panels": panels, "gallery": gallery, "callback_args":callback_args, "curves": curves, "timelines": timelines,
                "audio": audio, "audio_error": audio_error,
                "pictures": pictures, "picture_error": picture_error, "canvas": size,
            }),
        ),
        mounts,
        profiles,
        evidence: vec![],
    }))
}
