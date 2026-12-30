// SPDX-License-Identifier: MPL-2.0
//! The AZ System player: native ASB scripts over shared services. Screens are
//! built in for the first generation of the engine, and Squirrel scripts of the
//! game for the second.
#![forbid(unsafe_code)]
mod adv;
mod button;
mod data;
mod dialog;
mod files;
mod log;
mod player;
mod route;
mod screens;
mod settings;
mod script;
mod second;
mod sound;
mod stage;
mod store;
pub mod survey;
mod text;
mod transition;
mod world;

pub use script::Identity;
pub use second::Config as SecondConfig;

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
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct Config {
    /// What the program calls itself; the scripts are locked with it.
    pub identity: Identity,
}

/// Whether the screens of a title are known. They are part of its program
/// and not of the scripts.
pub fn supports(identity: &Identity) -> bool {
    identity.title == "Clover Heart's"
}

struct Factory;
impl VmFactory for Factory {
    fn create(&self, client: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "AZ System runs native ASB only");
        if spec.config.get("start").is_some() {
            let config: SecondConfig = serde_json::from_value(spec.config.clone())?;
            return Ok(Box::new(second::Vm::Fresh(client, config)));
        }
        let config: Config = serde_json::from_value(spec.config.clone())?;
        ensure!(supports(&config.identity), "the screens of {} are not known", config.identity.title);
        Ok(Box::new(player::Vm::Fresh(client, config)))
    }
}

pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("azsystem", Arc::new(Factory))
}

impl VmAdapter for player::Vm {
    fn engine_id(&self) -> &'static str {
        "azsystem"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        matches!(self, Self::Fresh(..) | Self::Starting { .. })
    }
    fn step(&mut self, host: &mut dyn HostServices, input: InputFrame, _: u32) -> crysirror_core::Result<VmYield> {
        self.tick(host, input).map_err(|error| Error::Io(format!("AZ System {error:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("AZ System keeps its own saves"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("AZ System keeps its own saves"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        match self {
            Self::Running(player) => player.diagnostics(),
            _ => b"{}".to_vec(),
        }
    }
}

impl VmAdapter for second::Vm {
    fn engine_id(&self) -> &'static str {
        "azsystem"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.starting()
    }
    fn step(&mut self, host: &mut dyn HostServices, input: InputFrame, _: u32) -> crysirror_core::Result<VmYield> {
        self.tick(host, input).map_err(|error| Error::Io(format!("AZ System {error:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("AZ System keeps its own saves"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("AZ System keeps its own saves"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        match self {
            Self::Running(player) => player.diagnostics(),
            _ => b"{}".to_vec(),
        }
    }
}
