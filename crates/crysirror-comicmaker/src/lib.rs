// SPDX-License-Identifier: MPL-2.0
//! The Interactive Comic Maker player: scripts of all three generations over
//! shared services.
#![forbid(unsafe_code)]
#[cfg(test)]
mod bench;
mod block;
mod csf;
mod desk;
mod effect;
mod files;
mod fonts;
mod list;
mod message;
mod player;
mod second;
mod sound;
mod stage;
pub mod survey;
mod third;
mod vars;

use anyhow::{Result, ensure};
use crysirror_core::{
    Error,
    service::{HostServices, InputFrame},
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::classic::{panel, sheet, store};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use std::sync::Arc;

/// An installed game with its package mounted as a folder.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct Config {
    /// Name of the package; saves are named after it.
    pub file: String,
    /// The script in the package.
    pub script: String,
    /// Folders in the order files are looked for.
    pub roots: Vec<String>,
    /// The script is one of the third generation.
    #[serde(default)]
    pub third: bool,
}

/// Title, the size of the canvas and the folder for loose files of a script of
/// the first two generations.
pub fn inspect(script: &[u8]) -> Option<(String, [u32; 2], String)> {
    let script = block::Text::parse(&block::decode(script));
    script.head("Comic")?;
    let (_, _, canvas) = csf::layout(&script);
    let title = script.text("Comic", "Title", "");
    Some((title, canvas.map(|n| n as u32), script.text("Comic", "DataDirectory", "")))
}

/// The same of a script of the third generation.
pub fn inspect_third(script: &[u8]) -> Option<(String, [u32; 2], String)> {
    let script = block::Text::parse(&block::decode(script));
    script.head("Comic")?;
    let size = |name, default| script.number("Comic", name, default).clamp(1, 8192) as u32;
    let canvas = [size("ImageWidth", 640), size("ImageHeight", 480)];
    Some((script.text("Comic", "Title", ""), canvas, script.text("Comic", "DataDirectory", "")))
}

struct Factory;
impl VmFactory for Factory {
    fn create(&self, client: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "Comic Maker runs its own scripts only");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        Ok(Box::new(player::Vm::Fresh(client, config)))
    }
}

pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("comicmaker", Arc::new(Factory))
}

impl VmAdapter for player::Vm {
    fn engine_id(&self) -> &'static str {
        "comicmaker"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.starting()
    }
    fn step(&mut self, host: &mut dyn HostServices, input: InputFrame, _: u32) -> crysirror_core::Result<VmYield> {
        self.tick(host, input).map_err(|error| Error::Io(format!("Comic Maker {error:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("Comic Maker keeps its own saves"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("Comic Maker keeps its own saves"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        match self {
            Self::Running(player) => player.diagnostics(),
            _ => b"{}".to_vec(),
        }
    }
}
