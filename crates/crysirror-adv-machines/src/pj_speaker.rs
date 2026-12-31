// SPDX-License-Identifier: MPL-2.0
//! SF0001 named message and backlog graphics.
use super::*;
use crate::scene::Layers;

const SLOT: i32 = 41810;
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Speakers {
    // LYRSADV 46AA90 pushes entries at the front of a linked list.
    // Removing the newest matching name exposes any older definition.
    records: Vec<(String, [u32; 4])>,
    loaded: [u32; 4],
}

impl Speakers {
    pub(super) fn valid(&self) -> bool {
        self.records.len() <= 65536 && self.records.iter().all(|r| r.0.len() <= 512)
    }
    fn find(&self, name: &str, history: bool) -> [u32; 4] {
        // 41C1C0 selects the suffix in the message window and prefix in history.
        let key = name
            .split_once(['＠', '→', '←'])
            .map(|(a, b)| if history { a } else { b })
            .unwrap_or(name);
        if key.is_empty() {
            return [0; 4];
        }
        self.records
            .iter()
            .rev()
            .find(|r| r.0 == key)
            .map(|r| r.1)
            .unwrap_or_default()
    }
}

impl Script {
    pub(super) fn speaker_op(&self, s: &mut State, op: u32, pos: usize) -> Result<()> {
        let records = &mut s.pj.speakers.records;
        let arg = |i: usize| word(&self.code, pos + i * 4);
        if op == 0x06010001 || (op == 0x06010202 && arg(1)? == 0) {
            records.clear();
        } else {
            let key = self.text(arg(1)?)?;
            if op == 0x06010202 {
                if let Some(i) = records.iter().rposition(|r| r.0 == key) {
                    records.remove(i);
                }
            } else {
                ensure!(
                    records.len() < 65536 && key.len() <= 512,
                    "speaker table limit"
                );
                let mut ids = [0; 4];
                for (i, id) in ids.iter_mut().take((op as u8 - 2) as usize).enumerate() {
                    *id = arg(i + 2)?;
                }
                records.push((key, ids));
            }
        }
        s.scene.dirty = true;
        Ok(())
    }

    // Resolve FL references on display. Registration does not read any images.
    pub(crate) fn pending_speaker(&self, s: &mut State) -> Result<Option<Output>> {
        let mut desired = s.pj.speakers.find(&s.scene.speaker, false);
        let log =
            s.pj.log_speaker()
                .map(|v| s.pj.speakers.find(v, true))
                .unwrap_or_default();
        desired[1] = log[1];
        desired[3] = log[3];
        for (i, id) in desired.into_iter().enumerate() {
            let slot = SLOT + i as i32;
            if id == s.pj.speakers.loaded[i] && (id == 0 || s.scene.pictures.contains_key(&slot)) {
                continue;
            }
            s.pj.speakers.loaded[i] = id;
            s.scene.dirty = true;
            if id == 0 {
                s.scene.remove(slot);
                s.pj.transforms.remove(&slot);
                s.pj.alpha.remove(&slot);
                continue;
            }
            let name = self.file(id)?;
            return self.layer(s, slot, name).map(Some);
        }
        Ok(None)
    }
}
impl Settings {
    pub(super) fn speaker_layers(&self, layers: &mut Layers) {
        for i in 0..4 {
            let key = 100002 + SLOT as u32 + i;
            let log = i % 2 == 1;
            if !log && self.ui.hidden {
                layers.remove(&key);
                continue;
            }
            if let Some(layer) = layers.get_mut(&key) {
                if log {
                    // Backlog graphic coordinates are relative to the entry.
                    let top = layer["rect"][1].as_i64().unwrap_or(0);
                    layer["rect"][1] = serde_json::json!(top + self.log_top() as i64);
                    layer["order"] = serde_json::json!([60001, i + 3]);
                } else {
                    layer["order"] = serde_json::json!([if i == 0 { 41020 } else { 41015 }, i]);
                }
                if i < 2 {
                    layers.remove(&(if log { 162000 } else { 1501 }));
                }
            }
        }
    }
}
