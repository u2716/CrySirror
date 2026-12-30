// SPDX-License-Identifier: MPL-2.0
#![forbid(unsafe_code)]
mod package;
pub use package::{Package, recognizes_package};
mod player;
mod script;
mod state;
mod view;
mod work;
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{
        AudioAsset, AudioParameters, AudioRequest, HostServices, InputFrame, PcmBus,
        PreparedAudioChannels, buttons,
    },
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Task, TaskPool};
use script::{Fade, Op};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use state::{Font, Mode, State};
use std::{collections::BTreeMap, sync::Arc};
use work::Book;
pub use work::recognizes_alpha;
type Map<T> = BTreeMap<String, T>;
const MAX_WORK: u64 = 16 << 20;
const MAX_SAVE: usize = 2 << 20;
pub fn recognizes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x13YuukiNovel WorkFile")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Asset-relative path of the original Yuuki!Novel WorkFile.
    pub work: String,
    #[serde(default)]
    pub package: Option<String>,
}
pub fn register(r: &mut AdapterRegistry) -> Result<()> {
    r.register("yuuki", Arc::new(Factory))
}
struct Factory;
impl VmFactory for Factory {
    fn create(&self, id: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "expected YNE project");
        let cfg: Config = serde_json::from_value(spec.config.clone())?;
        Ok(Box::new(Player {
            id,
            path: VfsPath::new(Mount::Asset, &cfg.work)?,
            pool: TaskPool::new("yuuki", 1, 4)?,
            task: None,
            game: None,
            audio: PreparedAudioChannels::new(id),
            display: view::Display::default(),
            last: None,
            menu: None,
            previous: None,
            loading: false,
            resume: false,
            bookmark: None,
            queued: None,
        }))
    }
}
struct Player {
    id: ClientId,
    path: VfsPath,
    pool: TaskPool,
    task: Option<Task<(Book, State, Option<State>)>>,
    game: Option<(Book, State)>,
    audio: PreparedAudioChannels,
    display: view::Display,
    last: Option<u64>,
    menu: Option<usize>,
    previous: Option<(i32, i32)>,
    loading: bool,
    resume: bool,
    bookmark: Option<State>,
    queued: Option<InputFrame>,
}
impl VmAdapter for Player {
    fn engine_id(&self) -> &'static str {
        "yuuki"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.game.is_none() || self.loading || (0..4).any(|n| self.audio.is_pending(n))
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(h, input, budget)
            .map_err(|e| Error::Io(format!("Yuuki!Novel: {e:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        let (_, s) = self
            .game
            .as_ref()
            .ok_or(Error::Invalid("Yuuki!Novel not loaded"))?;
        let data = serde_json::to_vec(s).map_err(|_| Error::Invalid("Yuuki!Novel state"))?;
        if data.len() > MAX_SAVE {
            return Err(Error::Invalid("bookmark too large"));
        }
        Ok(data)
    }
    fn restore(&mut self, data: &[u8]) -> crysirror_core::Result<()> {
        if data.len() > MAX_SAVE {
            return Err(Error::Invalid("bookmark too large"));
        }
        let (b, s) = self
            .game
            .as_mut()
            .ok_or(Error::Invalid("Yuuki!Novel not loaded"))?;
        let restored: State =
            serde_json::from_slice(data).map_err(|_| Error::Invalid("Yuuki!Novel state"))?;
        restored.validate(b).map_err(|e| Error::Io(e.to_string()))?;
        *s = restored;
        self.last = None;
        self.resume = true;
        self.menu = None;
        self.queued = None;
        Ok(())
    }
    fn diagnostics(&self) -> Vec<u8> {
        self.game.as_ref().map_or_else(||b"{}".to_vec(),|(b,s)|json!({
        "version":if b.version == work::ALPHA {json!("alpha1")} else {json!(b.version)},"title":b.title,"nodes":b.nodes.len(),"node":s.node,"pc":s.pc,
        "mode":format!("{:?}",s.mode),"selection":s.focus,"choices":if s.mode==Mode::Choice{s.links(b).len()}else{0},
        "text_runs":s.runs.len(),"sprites":s.sprites.len(),"music":s.tracks,"bookmark":self.bookmark.is_some(),
    }).to_string().into_bytes())
    }
}

#[cfg(test)]
mod tests;
