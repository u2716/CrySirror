// SPDX-License-Identifier: MPL-2.0
use crate::{
    machine::{Machine, Stop},
    sob::{Module, Variables},
};

fn words(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|n| n.to_le_bytes()).collect()
}

/// A module whose listed offsets hold offsets of its own.
fn module(magic: &[u8], code: &[i32], own: &[(i32, i32)], functions: &[(i32, i32)]) -> Vec<u8> {
    let mut links = vec![0, functions.len() as i32];
    links.extend(functions.iter().flat_map(|(a, b)| [*a, *b]));
    links.extend([0, 0, own.len() as i32]);
    links.extend(own.iter().flat_map(|(a, b)| [*a, *b]));
    links.push(0);
    let mut out = magic.to_vec();
    out.extend(words(&[links.len() as i32 * 4]));
    out.extend(words(&links));
    out.extend(words(&[code.len() as i32 * 4, code.len() as i32 * 4]));
    out.extend(words(code));
    out
}

pub(crate) fn machine() -> Machine {
    let library = Module::parse(&module(b"SOB2", &[1], &[], &[]), true).unwrap();
    let variables = [b"SOB1".to_vec(), words(&[0, 0, 0, 0])].concat();
    Machine::new(&Variables::parse(&variables).unwrap(), &library).unwrap()
}

#[test]
fn results_are_patched_into_later_operands() {
    // 7 - 3 is written into the operand of the push; the call gets its place.
    let code = [40, 0, 40, 14, 7, 3, 32, 8, 0, 5, 0, 0, 52, 8, 0, 12, 8, 1];
    let bytes = module(b"SOB0", &code, &[(8, 44), (24, 32), (48, 56)], &[(40, 9)]);
    let module = Module::parse(&bytes, false).unwrap();
    let mut m = machine();
    m.replace("test", &module).unwrap();
    let mut budget = 100;
    let Stop::Call(9, arguments, result) = m.run(&mut budget).unwrap() else {
        panic!("no call");
    };
    assert_eq!(m.memory.get(arguments).unwrap(), 4);
    m.memory.set(result, 5).unwrap();
    assert_eq!(m.run(&mut budget).unwrap(), Stop::Finished);
    assert!(!m.resume().unwrap());
}

#[test]
fn a_called_script_returns_to_its_caller() {
    let outer = Module::parse(&module(b"SOB0", &[0, 0, 1], &[], &[]), false).unwrap();
    let inner = Module::parse(&module(b"SOB0", &[1], &[], &[]), false).unwrap();
    let mut m = machine();
    m.replace("outer", &outer).unwrap();
    let mut budget = 100;
    assert_eq!(m.run(&mut budget).unwrap(), Stop::Frame);
    m.call("inner", &inner).unwrap();
    assert_eq!(m.script(), "INNER");
    assert_eq!(m.run(&mut budget).unwrap(), Stop::Finished);
    assert!(m.resume().unwrap());
    assert_eq!(m.script(), "OUTER");
    assert_eq!(m.run(&mut budget).unwrap(), Stop::Frame);
    assert_eq!(m.run(&mut budget).unwrap(), Stop::Finished);
}

/// `LUCIFEN_SCRIPTS` names a folder of unpacked scripts.
#[test]
#[ignore = "needs unpacked scripts"]
fn every_script_links() {
    let folder = std::path::PathBuf::from(std::env::var_os("LUCIFEN_SCRIPTS").unwrap());
    let read = |name: &str| std::fs::read(folder.join(name)).unwrap();
    let variables = Variables::parse(&read("user_var.sob")).unwrap();
    let library = Module::parse(&read("func_lib.sob"), true).unwrap();
    let mut m = Machine::new(&variables, &library).unwrap();
    let mut count = 0;
    for entry in std::fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        if path.extension().is_none_or(|e| e != "sob") || ["user_var", "func_lib"].contains(&&*name) {
            continue;
        }
        let module = Module::parse(&std::fs::read(&path).unwrap(), false).unwrap();
        m.replace(&name, &module).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        count += 1;
    }
    println!("{count} scripts, {} variables", variables.list.len());
}

/// `LUCIFEN_GAME` is an installed folder, `LUCIFEN_PROGRAM` its program.
#[test]
#[ignore = "needs an installed game"]
fn surveys_an_installed_game() -> anyhow::Result<()> {
    let folder = std::path::PathBuf::from(std::env::var("LUCIFEN_GAME")?);
    let program = std::env::var("LUCIFEN_PROGRAM")?;
    let open = |name: &str| -> anyhow::Result<std::sync::Arc<dyn crysirror_core::service::AssetReader>> {
        let bytes: std::sync::Arc<[u8]> = std::fs::read(folder.join(name))?.into();
        Ok(std::sync::Arc::new(crysirror_core::service::MemoryAssetReader(bytes)))
    };
    let found = crate::Survey::new(&program, &open)?;
    println!("{:?} {:?} {}", found.canvas, found.generation, found.identity);
    for pack in &found.packs {
        println!("{} {:x?}", pack.file, pack.key);
    }
    assert!(found.packs.len() > 5);
    Ok(())
}
