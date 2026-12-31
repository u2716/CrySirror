// SPDX-License-Identifier: MPL-2.0
//! Games of the relic Unified Game Platform (rUGP): their scripts over shared
//! services.
#![forbid(unsafe_code)]
mod areas;
mod extra;
#[cfg(test)]
mod trial;
mod files;
mod keyboard;
mod kn;
mod kn_movie;
mod kn_roll;
mod later;
mod machine;
mod messages;
#[expect(dead_code, reason = "the survey prints all that is read")]
mod model;
mod overlay;
mod paper;
mod player;
mod save;
mod shape;
#[expect(dead_code, reason = "the survey prints all that is read")]
mod shapes;
mod sound;
mod stage;
pub mod survey;
mod talk;
#[expect(dead_code, reason = "the survey prints all that is read")]
mod third;
mod vars;
mod window;
mod world;

use anyhow::{Result, ensure};
use crysirror_core::{
    Error,
    service::{HostServices, InputFrame},
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use std::sync::Arc;

/// An installed game.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct Config {
    /// The archive that holds the game, below the asset root.
    pub file: String,
}

struct Factory;
impl VmFactory for Factory {
    fn create(&self, client: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "rUGP runs its own scripts only");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        Ok(Box::new(player::Vm::Fresh(client, config)))
    }
}

pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("rugp", Arc::new(Factory))
}

impl VmAdapter for player::Vm {
    fn engine_id(&self) -> &'static str {
        "rugp"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.starting()
    }
    fn step(&mut self, host: &mut dyn HostServices, input: InputFrame, _: u32) -> crysirror_core::Result<VmYield> {
        self.tick(host, input).map_err(|error| Error::Io(format!("rUGP {error:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("rUGP keeps its own saves"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("rUGP keeps its own saves"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        match self {
            Self::Running(player) => player.diagnostics(),
            Self::Later(player, _) => player.diagnostics(),
            _ => b"{}".to_vec(),
        }
    }
}
