// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::source_path::SourceFile;
use crysirror_core::state::ClientId;
use crysirror_resource::{DecodeContext, io::read_all};

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let Some(script) = find(names, "scr.arc") else {
        return Ok(None);
    };
    let root = dir.canonicalize()?;
    let path = dir.join(script).canonicalize()?;
    ensure!(
        path.starts_with(&root) && path.is_file(),
        "invalid SCR volume"
    );
    let reader = SourceFile::open(path)?.into_reader();
    let mut magic = [0; 5];
    if reader.read_at(0, &mut magic)? != 5 {
        return Ok(None);
    }
    let (format, entry) = match &magic {
        b"LINK6" => ("kaguya/link6", "スタート.scr"),
        [b'L', b'I', b'N', b'2', _] => ("kaguya/link2", "start.scr"),
        _ => return Ok(None),
    };
    let cx = DecodeContext::new(ClientId(1));
    let fmt = crysirror_formats_arc::legacy_archive(format).context("KaGuYa archive reader")?;
    let archive = fmt.open(reader, &cx)?;
    let Some(start) = archive
        .entries()
        .iter()
        .find(|e| e.path.eq_ignore_ascii_case(entry))
    else {
        return Ok(None);
    };
    let bytes = read_all(archive.open(start.id, &cx)?.as_ref(), 8 << 20)?;
    let mut mounts = vec![];
    let mut mount = |stem: &str, file: &str| {
        mounts.push(ArchiveMount {
            source: file.into(),
            target: format!("__kaguya/{stem}"),
            fallback: false,
            options: json!({"format":format}),
        })
    };
    mount("scr", script);
    let (size, config) = if bytes.starts_with(b"[SCR-FILE]") && format == "kaguya/link2" {
        let table = find(names, "tblname.arc").context("KaGuYa needs tblname.arc")?;
        let text = find(names, "tblstr.arc").context("KaGuYa needs tblstr.arc")?;
        for stem in ["bgd", "cgd", "spd", "vrm", "mid", "wav", "voi"] {
            if let Some(file) = find(names, &format!("{stem}.arc")) {
                mount(stem, file)
            }
        }
        let mut inventory = None;
        let mut defaults: [String; 2] = Default::default();
        if let Some(exe) = find(names, "adv05.exe") {
            use sha2::{Digest, Sha256};
            let path = dir.join(exe).canonicalize()?;
            if path.starts_with(&root) && path.is_file() && path.metadata()?.len() == 253952 {
                let image = read_bounded(dir, exe, 253952)?;
                if format!("{:x}", Sha256::digest(&image))
                    == "a66595421b3f3072243bcb18677379b7c1c4a195fa1f4d5dca499cf85dd83caa"
                {
                    inventory = Some(exe);
                    for (slot, at) in defaults.iter_mut().zip([0x2e150, 0x2e158]) {
                        let raw = image
                            .get(at..at + 8)
                            .context("name field")?
                            .split(|b| *b == 0)
                            .next()
                            .unwrap_or_default();
                        *slot = encoding_rs::SHIFT_JIS.decode(raw).0.into_owned();
                    }
                }
            }
        }
        (
            [640, 480],
            json!({"inventory":inventory,"defaults":defaults,"entry":start.path,"names":table,"text":text}),
        )
    } else if bytes.starts_with(b"[SCR-Ver5.1]") && format == "kaguya/link6" {
        let params = find(names, "params.dat").context("KaGuYa needs params.dat")?;
        let data = read_bounded(dir, params, 32 << 20)?;
        ensure!(
            data.len() >= 27 && data.starts_with(b"[SCR-PARAMS]v05.7"),
            "unknown KaGuYa parameters"
        );
        let size = [19, 23].map(|i| u32::from_le_bytes(data[i..i + 4].try_into().unwrap()));
        ensure!(
            size.iter().all(|v| (1..=8192).contains(v)),
            "invalid KaGuYa dimensions"
        );
        let mut routes = vec![];
        if let Some(exe) = find(names, "start.exe") {
            use sha2::{Digest, Sha256};
            let path = dir.join(exe).canonicalize()?;
            if path.starts_with(&root) && path.is_file() && path.metadata()?.len() == 2107392 {
                let image = read_bounded(dir, exe, 2107392)?;
                if format!("{:x}", Sha256::digest(&image))
                    == "62fc070976746b75da536eeada384759a2743027431f1e0f9f99aa631d3b0b48"
                {
                    // Start 46ED90 registers 57..73 point into .rdata.
                    for i in 57..=73 {
                        let at = 0x171608 - 0x1c00 + i * 4;
                        let addr = u32::from_le_bytes(image[at..at + 4].try_into()?) as usize;
                        let raw = image
                            .get(addr - 0x400e00..)
                            .context("route pointer")?
                            .split(|b| *b == 0)
                            .next()
                            .unwrap_or_default();
                        routes.push(encoding_rs::SHIFT_JIS.decode(raw).0.into_owned());
                    }
                }
            }
        }
        let messages = find(names, "message.dat").context("KaGuYa needs message.dat")?;
        for stem in [
            "bgd", "vrm", "sp00", "sp01", "cg00", "cg01", "cg02", "cg03", "cg04", "cg05", "sed",
            "voice00", "voice01", "voice02",
        ] {
            if let Some(file) = find(names, &format!("{stem}.arc")) {
                mount(stem, file)
            }
        }
        if let Some(bgm) = find(names, "bgm.arc") {
            mount("bgm", bgm)
        }
        (
            size,
            json!({"routes":routes,"entry":start.path,"params":params,"messages":messages,"canvas":size}),
        )
    } else {
        bail!("unsupported KaGuYa SCR version")
    };
    Ok(Some(Plan {
        engine: "KaGuYa",
        project: project(name, size, "kaguya", config),
        mounts,
        profiles: Default::default(),
        evidence: vec![],
    }))
}
