// SPDX-License-Identifier: MPL-2.0
//! Player slots for SCR 5.1. Store table indices and SCR PCs, never asset
//! paths, renderer handles or decoded pictures. Reload before replacing the VM.
use super::*;
use crysirror_resource::io::read_all;
use serde::{Deserialize, Serialize};

const HEADER: &[u8] = b"CrySirror/SCR5.1/1\0";
const LIMIT: u64 = 4 << 20;
#[derive(Serialize, Deserialize)]
struct Call {
    file: usize,
    pc: usize,
    returns: Vec<usize>,
}
#[derive(Serialize, Deserialize)]
struct Snapshot {
    stack: Vec<Call>,
    offset: i32,
    values: BTreeMap<i32, i32>,
    seed: u32,
    point: i32,
    music: Option<i32>,
    rows: Vec<Row>,
    date: Option<String>,
    gauges: [Option<([i32; 2], i32)>; 2],
    hud: bool,
    label: String,
    history: Vec<i32>,
}
pub(super) struct Candidate {
    snapshot: Snapshot,
    frames: Vec<Frame>,
}
pub(super) enum Job {
    Save(usize, Task<()>),
    Load(Task<Candidate>),
    Scene(Candidate, Task<animation::Scene>),
}
pub(super) fn path(slot: usize) -> Result<VfsPath> {
    ensure!(slot <= SLOTS, "unknown SCR slot");
    Ok(VfsPath::new(
        Mount::Save,
        &format!("kaguya/scr51/{slot:02}.slot"),
    )?)
}
impl Player {
    fn snapshot_message(&self) -> Result<Snapshot> {
        let stack = self
            .frames
            .iter()
            .map(|f| {
                let file = self
                    .modern
                    .files
                    .iter()
                    .position(|name| *name == f.script.name)
                    .context("unknown script")?;
                Ok(Call {
                    file,
                    pc: f.pc,
                    returns: f.returns.clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Snapshot {
            stack,
            offset: self.offset,
            values: self.modern.values.clone(),
            seed: self.seed,
            point: self.modern.point,
            music: self.modern.music,
            rows: self.ui.rows.clone(),
            date: self.stage.date.clone(),
            gauges: self.stage.gauges,
            hud: self.stage.hud_visible,
            label: self.modern.label.clone(),
            history: self.ui.history.clone(),
        })
    }
    pub(super) fn slot_job(
        &mut self,
        h: &mut dyn HostServices,
        slot: usize,
        save: bool,
    ) -> Result<()> {
        let store = h.storage(self.id)?;
        let path = path(slot)?;
        if save {
            let snap = self.snapshot_message()?;
            self.ui.io = Some(Job::Save(
                slot,
                self.pool.spawn(move |cancel| {
                    let mut bytes = HEADER.to_vec();
                    serde_json::to_writer(&mut bytes, &snap)?;
                    ensure!(bytes.len() as u64 <= LIMIT, "SCR slot too large");
                    cancel.check()?;
                    store.write_atomic(&path, &bytes)?;
                    Ok(())
                })?,
            ));
        } else {
            let names = self
                .modern
                .files
                .iter()
                .enumerate()
                .filter(|(_, s)| s.ends_with(".scr") || s.ends_with(".bgm"))
                .map(|(i, s)| (i, s.clone()))
                .collect::<BTreeMap<_, _>>();
            self.ui.io = Some(Job::Load(self.pool.spawn(move |cancel| {
                let bytes = read_all(store.open_read(&path)?.as_ref(), LIMIT)?;
                let snapshot: Snapshot = serde_json::from_slice(
                    bytes.strip_prefix(HEADER).context("invalid SCR slot")?,
                )?;
                ensure!(
                    (1..=64).contains(&snapshot.stack.len())
                        && snapshot.rows.len() <= 255
                        && snapshot.history.len() <= 256
                        && snapshot.history.last() == Some(&snapshot.offset)
                        && snapshot.values.len() <= 65536
                        && snapshot.label.len() <= 2048
                        && snapshot.date.as_ref().is_none_or(|v| v.len() < 128),
                    "invalid SCR state"
                );
                if let Some(i) = snapshot.music {
                    let name = names
                        .get(&usize::try_from(i)?)
                        .and_then(|s| s.strip_suffix(".bgm"))
                        .context("invalid music")?;
                    store.open_asset(&VfsPath::new(
                        Mount::Asset,
                        &format!("__kaguya/bgm/{name}.ogg"),
                    )?)?;
                }
                for &(slot, group, x, y, _) in &snapshot.rows {
                    ensure!(
                        group >= 0 && i16::try_from(x).is_ok() && i16::try_from(y).is_ok(),
                        "invalid saved layer {slot}"
                    );
                }
                let mut frames = vec![];
                let mut scripts = BTreeMap::<usize, Arc<Script>>::new();
                let mut total = 0;
                for (depth, call) in snapshot.stack.iter().enumerate() {
                    cancel.check()?;
                    let name = names
                        .get(&call.file)
                        .filter(|name| name.ends_with(".scr"))
                        .context("invalid SCR file reference")?;
                    if !scripts.contains_key(&call.file) {
                        let p = VfsPath::new(Mount::Asset, &format!("__kaguya/scr/{name}"))?;
                        let data = read_all(store.open_asset(&p)?.as_ref(), 8 << 20)?;
                        total += data.len();
                        ensure!(total <= 64 << 20, "SCR stack size");
                        let script = Script::parse(name.clone(), data)?;
                        ensure!(script.modern, "unexpected SCR version");
                        scripts.insert(call.file, Arc::new(script));
                    }
                    let script = scripts[&call.file].clone();
                    script.fetch(call.pc)?;
                    if depth + 1 == snapshot.stack.len() {
                        ensure!(
                            script.after_message(call.pc, snapshot.offset),
                            "wrong SCR dialogue address"
                        );
                    }
                    ensure!(call.returns.len() <= 1024, "invalid SCR return stack");
                    for &p in &call.returns {
                        script.fetch(p)?;
                    }
                    frames.push(Frame {
                        script,
                        pc: call.pc,
                        returns: call.returns.clone(),
                        saved: (depth != 0).then(|| Box::new([0; 200])),
                    });
                }
                Ok(Candidate { snapshot, frames })
            })?));
        }
        let label = if save {
            "セーブ中…"
        } else {
            "ロード中…"
        };
        self.ui.notice = Some((label.into(), u64::MAX));
        if let Some(menu) = self.ui.menu {
            self.paint_menu(menu)
        } else {
            self.paint_message()
        }
    }
    pub(super) fn poll_slot(&mut self, h: &mut dyn HostServices) -> Result<()> {
        match self.ui.io.as_mut().context("missing slot task")? {
            Job::Save(slot, job) => {
                if job.poll_owner()?.is_none() {
                    return Ok(());
                }
                let slot = *slot;
                self.ui.io = None;
                self.ui.menu = None;
                self.ui.skin.slots[slot] = true;
                self.notice(
                    h,
                    if slot == 0 {
                        "クイックセーブ 完了".into()
                    } else {
                        format!("セーブ {slot:02} 完了")
                    },
                )?;
            }
            Job::Load(job) => {
                let Some(candidate) = job.poll_owner()? else {
                    return Ok(());
                };
                let snap = &candidate.snapshot;
                for &index in &snap.history {
                    self.modern.messages.get(index)?;
                }
                self.modern.messages.voices(snap.offset)?;
                let scene = self.prepare_scene(h, &snap.rows, -1)?;
                self.ui.io = Some(Job::Scene(candidate, scene));
            }
            Job::Scene(_, job) => {
                let Some(scene) = job.poll_owner()? else {
                    return Ok(());
                };
                let Some(Job::Scene(candidate, _)) = self.ui.io.take() else {
                    unreachable!()
                };
                let snap = candidate.snapshot;
                self.mount_animations(h, scene.mounts)?;
                self.audio.shutdown(h)?;
                if let Some(i) = snap.music {
                    let name = self.modern.files[i as usize]
                        .strip_suffix(".bgm")
                        .context("music")?;
                    self.sound(h, 0, format!("{name}.ogg"), true)?;
                }
                self.stage
                    .scene(scene.items, scene.animations, h.now_ms(), -1)?;
                self.frames = candidate.frames;
                self.seed = snap.seed;
                self.modern.values = snap.values;
                self.modern.label = snap.label;
                self.modern.point = snap.point;
                self.modern.music = snap.music;
                self.modern.effects.clear();
                self.modern.tracks = 0;
                self.modern.pending = None;
                self.stage.date = snap.date;
                self.stage.gauges = snap.gauges;
                self.stage.hud_visible = snap.hud;
                self.ui.rows = snap.rows;
                self.ui.history = snap.history;
                self.ui.history.pop();
                self.ui.log = None;
                self.ui.hidden = false;
                self.ui.title = false;
                self.ui.menu = None;
                self.stop_modes();
                self.start_message(h, snap.offset)?;
            }
        }
        Ok(())
    }
}
