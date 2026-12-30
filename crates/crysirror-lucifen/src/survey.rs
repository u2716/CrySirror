// SPDX-License-Identifier: MPL-2.0
//! What the installed files say before the game runs: its screen, its title,
//! how its interpreter counts native functions and which keys its archives
//! have. The first script works the keys out, so it runs here on its own.
use crate::{
    machine::{Machine, Stop},
    sob::{Module, Variables},
};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{service::AssetReader, state::ClientId};
use crysirror_resource::{DecodeContext, MemoryKeyProvider, io::read_all};
use std::{collections::BTreeMap, sync::Arc};

/// Archive format of the shared decoders.
pub const FORMAT: &str = "lucifen/lpk";
/// The script that runs a game.
pub const MAIN: &str = "MAIN";
/// The script that prepares it, with the keys of the archives.
const ENTRY: &str = "GAMEINIT";

/// Keys every archive starts from.
const BASE: [u32; 2] = [0xA5B9_AC6B, 0x9A63_9DE5];
const ROTATION: u32 = 0x3174_6285;
const XOR: u8 = 0x5D;

/// Native functions of the first interpreter.
const FUNCTIONS: u32 = 798;
/// Added to the numbers of functions the first interpreter does not have.
pub(crate) const LATER: u32 = 0x1000;

/// How an interpreter numbers its native functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Generation {
    First,
    /// Six more functions, three of the old ones replaced.
    Second,
}

impl Generation {
    /// The number a call has in the first interpreter.
    pub(crate) fn function(self, id: u32) -> Option<u32> {
        let (added, gone): (&[u32], &[u32]) = match self {
            Self::First => (&[], &[]),
            Self::Second => (&[90, 91, 437, 511, 512, 513, 698, 758], &[508, 509]),
        };
        let before = added.partition_point(|n| *n < id);
        if added.get(before) == Some(&id) {
            return Some(LATER + id);
        }
        let id = gone.iter().fold(id - before as u32, |id, n| id + u32::from(id >= *n));
        Some(id).filter(|id| *id < FUNCTIONS)
    }
    /// The first script starts with a check that ends in a message box.
    fn of(module: &Module) -> Result<Self> {
        let mut calls = module.functions.clone();
        calls.sort_unstable();
        match calls.get(1).map(|(_, function)| *function) {
            Some(0x311) => Ok(Self::First),
            Some(0x317) => Ok(Self::Second),
            other => bail!("unknown Lucifen interpreter: message box {other:x?}"),
        }
    }
}

/// An archive and the keys its names and contents are encrypted with.
pub struct Pack {
    pub file: String,
    /// What the script sets besides; zero for the scripts themselves.
    pub key: [u32; 2],
}
impl Pack {
    /// Folder its files appear in.
    pub fn stem(&self) -> String {
        self.file.rsplit_once('.').map_or(&*self.file, |(stem, _)| stem).to_ascii_lowercase()
    }
    fn material(&self) -> Vec<u8> {
        let words = [BASE[0], BASE[1], self.key[0], self.key[1], ROTATION];
        let mut out: Vec<u8> = words.iter().flat_map(|n| n.to_le_bytes()).collect();
        out.push(XOR);
        out
    }
}

pub struct Survey {
    pub canvas: [u32; 2],
    pub generation: Generation,
    /// The identity the scripts check the program for.
    pub identity: String,
    pub packs: Vec<Pack>,
}

/// A program that is not the game's.
#[derive(Debug)]
pub struct NoIdentity;
impl std::fmt::Display for NoIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no Lucifen identity in the program")
    }
}
impl std::error::Error for NoIdentity {}

/// `{8-4-4-4-12}`, the first one in the program.
fn identity(program: &[u8]) -> Option<&str> {
    program.windows(38).filter(|w| w[0] == b'{' && w[37] == b'}').find_map(|w| {
        let fits = w[1..37].iter().enumerate().all(|(i, byte)| match i {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        });
        std::str::from_utf8(w).ok().filter(|_| fits)
    })
}

impl Survey {
    /// `open` finds a file of the game's folder by its name.
    pub fn new(program: &str, open: &dyn Fn(&str) -> Result<Arc<dyn AssetReader>>) -> Result<Self> {
        let program = read_all(open(program)?.as_ref(), 64 << 20)?;
        let identity = identity(&program).ok_or(NoIdentity)?.to_owned();
        let scripts = Pack { file: "SCRIPT.LPK".into(), key: [0; 2] };
        let client = ClientId(1);
        let mut cx = DecodeContext::new(client);
        let keys = MemoryKeyProvider::default();
        keys.insert(client, FORMAT, scripts.material())?;
        cx.keys = Arc::new(keys);
        cx.source_name = Some(scripts.file.clone());
        cx.parameters.insert(FORMAT.into(), serde_json::json!({"key_id": FORMAT}));
        let format = crysirror_formats_arc::legacy_archive(FORMAT).context("no LPK decoder")?;
        let archive = format.open(open(&scripts.file)?, &cx).context("SCRIPT.LPK")?;
        let names: BTreeMap<String, u64> =
            archive.entries().iter().map(|entry| (entry.path.to_ascii_uppercase(), entry.id.into())).collect();
        let read = |name: &str| -> Result<Vec<u8>> {
            let id = names.get(name).with_context(|| format!("no Lucifen file {name}"))?;
            read_all(archive.open((*id).try_into()?, &cx)?.as_ref(), 16 << 20)
        };
        // The window: a flag byte pair, then width and height.
        let window = read("LL_APP.SYS")?;
        ensure!(window.len() >= 6, "Lucifen LL_APP.SYS");
        let size = |at: usize| u32::from(u16::from_le_bytes([window[at], window[at + 1]]));
        let canvas = [size(2), size(4)];
        ensure!(canvas.iter().all(|n| (1..=8192).contains(n)), "Lucifen screen {canvas:?}");
        let script = |name: &str| Module::parse(&read(&format!("{}.SOB", name.to_ascii_uppercase()))?, false);
        let first = script(ENTRY)?;
        let generation = Generation::of(&first)?;
        let variables = Variables::parse(&read("USER_VAR.SOB")?)?;
        let library = Module::parse(&read("FUNC_LIB.SOB")?, true)?;
        let mut packs = keyed(&variables, &library, generation, &identity, first, &script)?;
        packs.insert(0, scripts);
        Ok(Self { canvas, generation, identity, packs })
    }

    /// The keys under the names of their archives.
    pub fn keys(&self, client: ClientId) -> Result<MemoryKeyProvider> {
        let keys = MemoryKeyProvider::default();
        for pack in &self.packs {
            keys.insert(client, &pack.stem(), pack.material())?;
        }
        Ok(keys)
    }
}

/// Runs the first script up to its screen and notes the archives it opens.
fn keyed(
    variables: &Variables,
    library: &Module,
    generation: Generation,
    identity: &str,
    first: Module,
    script: &dyn Fn(&str) -> Result<Module>,
) -> Result<Vec<Pack>> {
    let mut machine = Machine::new(variables, library)?;
    machine.call(ENTRY, &first)?;
    let mut packs = vec![];
    let mut key = [0; 2];
    let mut next = None;
    let mut budget = 4_000_000;
    loop {
        match machine.run(&mut budget)? {
            Stop::Budget => bail!("the first Lucifen script opens no screen"),
            Stop::Frame => {
                if let Some(name) = next.take() {
                    let name: String = name;
                    machine.call(&name, &script(&name)?)?;
                }
            }
            Stop::Finished => {
                if !machine.resume()? {
                    return Ok(packs);
                }
            }
            Stop::Call(id, arguments, result) => {
                let a = |i: u32| machine.memory.get(arguments + i * 4);
                let value = match generation.function(id) {
                    Some(0) => {
                        next = Some(machine.memory.text(a(0)?)?);
                        1
                    }
                    Some(0x2) => bail!("the first Lucifen script gave up"),
                    // The sprite library is there.
                    Some(0x6) => 1,
                    Some(0x7) if a(0)? == 0 => {
                        let (at, length) = (a(1)?, a(2)?);
                        ensure!(length > 38, "Lucifen identity buffer");
                        machine.memory.set_raw(at, identity.as_bytes())?;
                        0
                    }
                    Some(0x39) => {
                        let (to, from) = (a(0)?, a(1)?);
                        let text = machine.memory.raw(from)?.to_vec();
                        machine.memory.set_raw(to, &text)?;
                        to
                    }
                    Some(0x3C) => {
                        let (to, from) = (a(0)?, a(1)?);
                        let text = [machine.memory.raw(to)?, machine.memory.raw(from)?].concat();
                        machine.memory.set_raw(to, &text)?;
                        to
                    }
                    Some(0x66) => {
                        key = [a(2)? as u32, a(3)? as u32];
                        1
                    }
                    Some(0x67) => {
                        packs.push(Pack { file: machine.memory.text(a(0)?)?, key });
                        1
                    }
                    // The screen: every archive is known by now.
                    Some(0xDE) => return Ok(packs),
                    _ => 0,
                };
                machine.memory.answer(result as i32, value)?;
            }
        }
    }
}
