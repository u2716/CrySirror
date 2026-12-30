// SPDX-License-Identifier: MPL-2.0
//! Optional installed-game coverage. Read only scenario records, never copy
//! individual entries to disk or expose strings in test output.
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    service::{AssetReader, MemoryAssetReader},
    state::ClientId,
};
use crysirror_resource::{DecodeContext, DependencyResolver, read_all};
use std::sync::Arc;

struct Volume(Arc<dyn AssetReader>);
impl DependencyResolver for Volume {
    fn open(&self, path: &str) -> Result<Arc<dyn AssetReader>> {
        ensure!(path == "Arc04.dat", "unexpected dependency");
        Ok(self.0.clone())
    }
}
#[test]
#[ignore = "requires CYBERWORKS_GAME containing the 2018 Arc01.dat and Arc04.dat"]
fn installed_scenarios() -> Result<()> {
    let dir =
        std::path::PathBuf::from(std::env::var_os("CYBERWORKS_GAME").context("CYBERWORKS_GAME")?);
    let read = |name: &str| -> Result<Arc<dyn AssetReader>> {
        let path = dir.join(name);
        ensure!(path.metadata()?.len() <= 32 << 20, "test volume size");
        Ok(Arc::new(MemoryAssetReader(Arc::from(std::fs::read(path)?))))
    };
    let fmt = crysirror_formats_arc::legacy_archive("cyberworks/dat").unwrap();
    let mut cx = DecodeContext::new(ClientId(1));
    cx.source_name = Some("Arc01.dat".into());
    cx.parameters.insert(
        "cyberworks/dat".into(),
        serde_json::json!({"data_files":["Arc04.dat"]}),
    );
    cx.resolver = Some(Arc::new(Volume(read("Arc04.dat")?)));
    let archive = fmt.open(read("Arc01.dat")?, &cx)?;
    let mut count = 0;
    let mut rows = 0;
    let mut framed = 0;
    let mut commands = std::collections::BTreeSet::new();
    for e in archive
        .entries()
        .iter()
        .filter(|e| e.metadata["native_type"] == "a0")
    {
        let script = read_all(archive.open(e.id, &cx)?.as_ref(), 8 << 20)?;
        rows += crysirror_cyberworks::validate_scenario(&script)
            .with_context(|| format!("scenario {}", e.id))?;
        // Count the length-prefixed boundaries independently of the VM.
        // Do not log text or store any game records.
        let mut data = script.as_slice();
        while !data.is_empty() {
            let (size, tail) = data.split_first_chunk::<4>().context("record length")?;
            let (record, rest) = tail
                .split_at_checked(u32::from_le_bytes(*size) as usize)
                .context("record body")?;
            if let Some(operands) = record.strip_prefix(b"M#N") {
                let op = i32::from_le_bytes(*operands.first_chunk().context("command")?);
                commands.insert(op);
            }
            data = rest;
            framed += 1;
        }
        count += 1;
    }
    assert_eq!(rows, framed);
    eprintln!(
        "{count} scenarios, {framed} records, {} command IDs",
        commands.len()
    );
    assert_eq!((count, rows, commands.len()), (175, 141453, 88));
    for op in [60, 63, 64, 85, 86, 155] {
        ensure!(commands.contains(&op), "expected scenario command {op}");
    }
    let mut layers = 0;
    for e in archive
        .entries()
        .iter()
        .filter(|e| e.metadata["native_type"] == "f0")
    {
        let table = read_all(archive.open(e.id, &cx)?.as_ref(), 1 << 20)?;
        crysirror_cyberworks::validate_layer(&table).with_context(|| format!("f0 {}", e.id))?;
        layers += 1;
    }
    assert_eq!(layers, 248);
    let e = archive
        .entries()
        .iter()
        .find(|e| e.metadata["native_type"] == "l0")
        .context("missing order list")?;
    let orders = read_all(archive.open(e.id, &cx)?.as_ref(), 65536)?;
    assert_eq!(crysirror_cyberworks::masked_orders(&orders)?.len(), 2);
    let mut groups = Vec::new();
    for e in archive
        .entries()
        .iter()
        .filter(|e| e.metadata["native_type"] == "e0")
    {
        let bytes = read_all(archive.open(e.id, &cx)?.as_ref(), 1 << 20)?;
        groups.push(
            crysirror_cyberworks::validate_panel(&bytes).with_context(|| format!("e0 {}", e.id))?,
        );
    }
    assert_eq!(
        groups,
        [4, 5, 9, 7, 11, 12, 10, 10, 11, 11, 24, 24, 24, 24, 24, 10]
    );
    let e = archive
        .entries()
        .iter()
        .find(|e| e.metadata["native_type"] == "x0")
        .context("missing gallery")?;
    let bytes = read_all(archive.open(e.id, &cx)?.as_ref(), 65536)?;
    assert_eq!(crysirror_cyberworks::validate_gallery(&bytes)?, 30);
    let mut curves = 0;
    for e in archive
        .entries()
        .iter()
        .filter(|e| e.metadata["native_type"] == "r0")
    {
        let bytes = read_all(archive.open(e.id, &cx)?.as_ref(), 2 << 20)?;
        crysirror_cyberworks::validate_curve(&bytes, curves)?;
        curves += 1;
    }
    assert_eq!(curves, 44);
    let mut frames = Vec::new();
    for e in archive
        .entries()
        .iter()
        .filter(|e| e.metadata["native_type"] == "m0")
    {
        let bytes = read_all(archive.open(e.id, &cx)?.as_ref(), 8 << 20)?;
        frames.push(crysirror_cyberworks::validate_timeline(&bytes)?);
    }
    assert_eq!(frames, [301, 2906, 27001, 19241]);
    Ok(())
}
