// SPDX-License-Identifier: MPL-2.0
//! The Yuka System script player: native YKS semantics over shared services.
#![forbid(unsafe_code)]
mod assets;
mod compose;
mod effect;
mod entry;
mod game;
mod history;
#[cfg(test)]
mod install;
mod keys;
mod keywait;
mod ops;
mod save;
mod script;
mod select;
mod settings;
mod sound;
mod stage;
#[cfg(test)]
mod tests;
mod text;
mod vm;
mod wait;
mod zones;

use anyhow::{Result, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{HostServices, InputFrame},
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use std::sync::Arc;

/// Native Yuka System game directory mounted by the player.
#[derive(serde::Deserialize)]
pub struct Config {
    /// Asset roots, highest priority first; the empty one is the game folder.
    pub roots: Vec<String>,
    /// YKS001 boot script relative to a mounted volume.
    pub entry: String,
    /// WindowSize from default.ini in logical pixels.
    pub canvas: [u32; 2],
}

struct Factory;
impl VmFactory for Factory {
    fn create(&self, client: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "Yuka runs native YKS only");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        ensure!(
            (1..=64).contains(&config.roots.len())
                && config.canvas.iter().all(|n| (1..=8192).contains(n)),
            "Yuka client limits"
        );
        for root in config.roots.iter().filter(|root| !root.is_empty()) {
            VfsPath::new(Mount::Asset, root)?;
        }
        VfsPath::new(Mount::Asset, &config.entry)?;
        Ok(Box::new(vm::Player::new(client, config)?))
    }
}

pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("yuka", Arc::new(Factory))
}

impl VmAdapter for vm::Player {
    fn engine_id(&self) -> &'static str {
        "yuka"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.waits.last().is_some_and(wait::Wait::is_preparation)
    }
    fn step(
        &mut self,
        host: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(host, input, budget).map_err(|error| {
            let place = self.frames.last();
            Error::Io(format!(
                "Yuka {} at word {}: {error:#}",
                place.map_or("", |frame| &frame.name),
                place.map_or(0, |frame| frame.pc),
            ))
        })
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("Yuka keeps its own saves"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("Yuka keeps its own saves"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        vm::Player::diagnostics(self)
    }
}
