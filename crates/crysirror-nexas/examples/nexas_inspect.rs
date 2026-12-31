// SPDX-License-Identifier: MPL-2.0
//! Inspect installed NeXAS archives and validate every counted BIN script.
//! A single archive entry is decoded at a time. No game data is exported.
use anyhow::{Context, Result, ensure};
use crysirror_core::{service::AssetReader, state::ClientId};
use crysirror_nexas::{
    Script, config as tdm,
    vm::{Machine, Memory, Stop},
};
use crysirror_resource::{DecodeContext, FormatRegistry, read_all};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::{Arc, Mutex},
};

struct Disk(Mutex<fs::File>, u64);
impl AssetReader for Disk {
    fn len(&self) -> crysirror_core::Result<u64> {
        Ok(self.1)
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> crysirror_core::Result<usize> {
        let mut f = self
            .0
            .lock()
            .map_err(|_| crysirror_core::Error::Io("archive unavailable".into()))?;
        f.seek(SeekFrom::Start(offset))
            .and_then(|_| f.read(buf))
            .map_err(|e| crysirror_core::Error::Io(e.to_string()))
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let dir = args
        .next()
        .context("usage: nexas_inspect GAME_DIR [--verify]")?;
    let verify = match args.next() {
        Some(opt) if opt == "--verify" => true,
        None => false,
        _ => anyhow::bail!("expected --verify"),
    };
    ensure!(args.next().is_none(), "unexpected argument");
    let mut registry = FormatRegistry::default();
    crysirror_formats_arc::register(&mut registry)?;
    let cx = DecodeContext::new(ClientId(1));
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("pac"))
            && path.is_file()
        {
            paths.push(path);
        }
    }
    paths.sort();
    let mut ops = BTreeMap::<u32, u64>::new();
    let mut calls = BTreeMap::<u16, u64>::new();
    let mut stops = 0;
    let mut total = 0;
    let mut system = false;
    for path in paths {
        let file = fs::File::open(&path)?;
        let len = file.metadata()?.len();
        let name = path.file_name().unwrap().to_string_lossy();
        let scripts = name.eq_ignore_ascii_case("Script.pac");
        let config = name.eq_ignore_ascii_case("Config.pac");
        let (_, pac) = registry
            .open(
                Arc::new(Disk(Mutex::new(file), len)),
                Some("nexas/pac"),
                &cx,
            )
            .with_context(|| name.to_string())?;
        let mut checked = 0;
        let mut tables = 0;
        let mut rows = 0;
        let mut expected = None;
        for e in pac.entries() {
            if !(scripts || config || verify) {
                continue;
            }
            let reader = pac
                .open(e.id, &cx)
                .with_context(|| format!("{name}/{}", e.path))?;
            ensure!(reader.len()? == e.size, "entry length mismatch");
            checked += 1;
            if config
                && Path::new(&e.path)
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("dat"))
            {
                let bytes = read_all(reader.as_ref(), cx.limits.max_entry_size)?;
                if e.path.eq_ignore_ascii_case("TDM45.dat") {
                    expected = Some(tdm::catalog(&bytes)?.len());
                } else {
                    rows += tdm::visit(&bytes, |_, _, _| Ok(())).with_context(|| e.path.clone())?;
                    tables += 1;
                }
            }
            if !scripts
                || !Path::new(&e.path)
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("bin"))
            {
                continue;
            }
            let bytes = read_all(reader.as_ref(), cx.limits.max_entry_size)?;
            let bytes = crysirror_nexas::normalize(&e.path, bytes);
            if e.path.eq_ignore_ascii_case("__global.bin") {
                Script::globals(&bytes).with_context(|| e.path.clone())?;
                continue;
            }
            let script = Script::parse(&bytes).with_context(|| e.path.clone())?;
            total += 1;
            system |= e.path.eq_ignore_ascii_case("system.bin");
            if verify {
                // No host state is fabricated. Stop at the first request.
                let mut memory = Memory::default();
                let mut vm = Machine::load(&script, &mut memory).with_context(|| e.path.clone())?;
                match vm
                    .run(&script, &mut memory, true, 1_000_000)
                    .with_context(|| format!("{} record {}", e.path, vm.pc()))?
                {
                    Stop::Call { selector, args, .. } => {
                        stops += 1;
                        if e.path.eq_ignore_ascii_case("system.bin") {
                            println!(
                                "System.bin: record {} calls {selector} with {} arguments",
                                vm.pc(),
                                args.len()
                            );
                        }
                    }
                    Stop::Budget => anyhow::bail!("{} did not yield", e.path),
                    Stop::End => {}
                }
            }
            let functions = script.functions.values().flat_map(|f| f.instructions());
            for inst in script.instructions().chain(functions) {
                if inst.opcode == 7 {
                    *calls.entry(inst.operand as u16).or_default() += 1;
                }
                *ops.entry(inst.opcode).or_default() += 1;
            }
        }
        if let Some(n) = expected {
            ensure!(n == tables, "TDM45 table count mismatch");
            println!("TDM45: {tables} tables, {rows} rows");
        }
        println!("{name}: {} entries, {checked} opened", pac.entries().len());
    }
    ensure!(system, "missing System.bin in Script.pac");
    println!(
        "{total} scripts, {} instructions, {} distinct opcodes",
        ops.values().sum::<u64>(),
        ops.len()
    );
    println!("{} distinct host selectors", calls.len());
    if verify {
        println!("{stops} scripts suspended at first host call");
    }
    for (op, n) in ops {
        println!("{op:#04x}\t{n}");
    }
    Ok(())
}
