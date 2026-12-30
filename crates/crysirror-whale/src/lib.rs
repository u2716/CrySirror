// SPDX-License-Identifier: MPL-2.0
//! The Whale player: native scenario scripts, and the screens some games
//! write in Squirrel, over shared services.
#![forbid(unsafe_code)]
mod clip;
mod effects;
mod expr;
mod files;
mod flow;
mod image;
mod input;
mod letters;
mod message;
mod movie;
mod natives;
mod player;
mod save;
mod script;
mod settings;
mod sound;
mod squirrel;
mod stage;
mod store;
mod text;
mod value;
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

/// An installed game: `script.dat` and its other archives, mounted by number.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct Config {
    pub title: String,
    /// The size of the picture, before the scripts tell in what units they
    /// count.
    pub canvas: [u32; 2],
    pub volumes: usize,
}

struct Factory;
impl VmFactory for Factory {
    fn create(&self, client: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "Whale runs native scripts only");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        ensure!((1..=16).contains(&config.volumes), "Whale archives");
        Ok(Box::new(player::Vm::Fresh(client, config)))
    }
}

pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("whale", Arc::new(Factory))
}

impl VmAdapter for player::Vm {
    fn engine_id(&self) -> &'static str {
        "whale"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.starting()
    }
    fn step(&mut self, host: &mut dyn HostServices, input: InputFrame, _: u32) -> crysirror_core::Result<VmYield> {
        self.tick(host, input).map_err(|error| Error::Io(format!("Whale {error:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("Whale keeps its own saves"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("Whale keeps its own saves"))
    }
    fn request_close(&mut self) -> bool {
        self.close()
    }
    fn diagnostics(&self) -> Vec<u8> {
        match self {
            Self::Running(player) => player.diagnostics(),
            _ => b"{}".to_vec(),
        }
    }
}
