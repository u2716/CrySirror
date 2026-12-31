// SPDX-License-Identifier: MPL-2.0
//! Three independent ADV instruction formats sharing a host-facing player.
#![forbid(unsafe_code)]
mod age;
mod agf;
pub use age::catalog_canvas;
mod hotspot;
mod neko;
mod pajamas;
mod pj_buttons;
mod pj_cursor;
mod pj_mark;
mod pj_planes;
mod pj_scroll;
mod pj_text;
mod pj_thumb;
mod pj_transition;
mod pj_weather;
mod player;
mod scene;

use anyhow::{Context, Result, ensure};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::ClientStorage,
    state::ClientId,
};
use crysirror_resource::io::read_all;
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const PJ_HEADER: &[u8] = b"PJADV_SF0001";
pub const NEKO_HEADER: &[u8] = b"NEKOSDK_ADVSCRIPT2\0";
pub const AGE_HEADER: &[u8] = b"SYS4";
pub const AGE_INDEX: &[u8] = b"S4IC";

/// Paths are client-relative, including any package mount prefix.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Script or, for a catalog launch, SYS4INI.BIN.
    pub entry: String,
    /// PJADV text table.
    #[serde(default)]
    pub text: Option<String>,
    /// PJADV filename table.
    #[serde(default)]
    pub names: Option<String>,
    /// Mounted game data roots, in lookup order.
    #[serde(default)]
    pub roots: Vec<String>,
    /// Logical canvas size in pixels.
    pub canvas: [u32; 2],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Engine {
    Pajamas,
    Neko,
    Age,
}
impl Engine {
    fn id(self) -> &'static str {
        match self {
            Self::Pajamas => "pajamas",
            Self::Neko => "nekosdk",
            Self::Age => "arcgameengine",
        }
    }
}
impl VmFactory for Engine {
    fn create(
        &self,
        id: ClientId,
        spec: &ClientSpec,
    ) -> Result<Box<dyn crysirror_core::vm::VmAdapter>> {
        ensure!(spec.program.is_empty(), "native script required");
        let c: Config = serde_json::from_value(spec.config.clone())?;
        ensure!(
            c.canvas.iter().all(|v| (200..=8192).contains(v)),
            "invalid ADV canvas"
        );
        Ok(Box::new(player::Player::new(*self, id, c)))
    }
}
pub fn register_pajamas(r: &mut AdapterRegistry) -> Result<()> {
    r.register(Engine::Pajamas.id(), Arc::new(Engine::Pajamas))
}
pub fn register_nekosdk(r: &mut AdapterRegistry) -> Result<()> {
    r.register(Engine::Neko.id(), Arc::new(Engine::Neko))
}
pub fn register_arcgameengine(r: &mut AdapterRegistry) -> Result<()> {
    r.register(Engine::Age.id(), Arc::new(Engine::Age))
}

const MAX_FILE: u64 = 64 << 20;
fn read(fs: &dyn ClientStorage, name: &str) -> Result<Vec<u8>> {
    let src = fs
        .open_asset(&VfsPath::new(Mount::Asset, name)?)
        .with_context(|| name.to_string())?;
    read_all(src.as_ref(), MAX_FILE)
}
fn word(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        b.get(at..)
            .and_then(|v| v.get(..4))
            .context("truncated script word")?
            .try_into()
            .unwrap(),
    ))
}
fn sjis(b: &[u8]) -> Result<String> {
    let b = b.split(|x| *x == 0).next().unwrap_or_default();
    ensure!(b.len() <= 65536, "oversized string");
    Ok(encoding_rs::SHIFT_JIS
        .decode_without_bom_handling_and_without_replacement(b)
        .context("invalid CP932")?
        .replace("\r\n", "\n"))
}

#[cfg(test)]
mod tests;
