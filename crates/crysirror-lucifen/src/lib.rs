// SPDX-License-Identifier: MPL-2.0
//! The Lucifen script player: native SOB semantics over shared services.
#![forbid(unsafe_code)]
mod anime;
mod compose;
mod dialog;
mod disk;
mod draw;
mod effects;
mod font;
mod input;
mod layers;
mod machine;
mod made;
mod memory;
mod motion;
mod movie;
mod panels;
mod panes;
mod pcm;
mod pen;
mod player;
mod save;
mod settings;
mod sheet;
mod shapes;
mod sob;
mod sound;
mod store;
mod surface;
pub mod survey;
mod system;
mod text;
#[cfg(test)]
mod functions_tests;
#[cfg(test)]
mod tests;
mod transition;
mod widgets;
mod wipes;

pub use survey::{Generation, Survey};

use anyhow::{Result, ensure};
use crysirror_core::{
    Error,
    service::{HostServices, InputFrame},
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use std::sync::Arc;

/// An installed game with its archives mounted as folders.
#[derive(serde::Deserialize, serde::Serialize)]
pub struct Config {
    /// First script, without folder and extension.
    pub entry: String,
    pub canvas: [u32; 2],
    pub generation: Generation,
    /// File name of the program, which the archive keys depend on.
    pub program: String,
    /// What the scripts check the program for.
    pub identity: String,
}

struct Factory;
impl VmFactory for Factory {
    fn create(&self, client: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "Lucifen runs native SOB only");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        ensure!(
            config.canvas.iter().all(|n| (1..=8192).contains(n)) && config.identity.len() <= 260,
            "Lucifen client limits"
        );
        Ok(Box::new(player::Vm::Fresh(client, config)))
    }
}

pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("lucifen", Arc::new(Factory))
}

impl VmAdapter for player::Vm {
    fn engine_id(&self) -> &'static str {
        "lucifen"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        matches!(self, Self::Fresh(..) | Self::Starting { .. })
    }
    fn step(&mut self, host: &mut dyn HostServices, input: InputFrame, budget: u32) -> crysirror_core::Result<VmYield> {
        self.tick(host, input, budget).map_err(|error| Error::Io(format!("Lucifen {error:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("Lucifen keeps its own saves"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("Lucifen keeps its own saves"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        match self {
            Self::Running(player) => player.diagnostics(),
            _ => b"{}".to_vec(),
        }
    }
}
