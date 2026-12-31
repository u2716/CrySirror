// SPDX-License-Identifier: MPL-2.0
//! Disk and codecs run under the player's existing single-owner task boundary.
//! UI, media, surface leases and continuations are published on the owner.
use super::*;
use crate::age::save::{Completed, Dialog, Picker, Request};
use crysirror_core::service::EngineQuery;

const DIALOG_ID: u32 = 0x414745;

fn dialog_result(bytes: &[u8], owner: ClientId) -> Result<Option<bool>> {
    ensure!(bytes.len() <= 65536, "AGE dialog event size");
    let events: Vec<serde_json::Value> = serde_json::from_slice(bytes)?;
    for event in events {
        if event["kind"] == "dialog_result"
            && event["widget"]["owner"] == owner.0
            && event["widget"]["id"] == DIALOG_ID
        {
            return match event["value"].as_f64() {
                Some(1.) => Ok(Some(true)),
                Some(2.) => Ok(Some(false)),
                _ => bail!("unknown AGE dialog button"),
            };
        }
    }
    Ok(None)
}

fn store_range(profile: &mut Profile, state: &State, range: std::ops::Range<u32>) {
    for key in range {
        profile
            .ints
            .insert(key, state.ints.get(&key).copied().unwrap_or(0));
    }
}

impl Player {
    fn age_dialog(&mut self, h: &mut dyn HostServices, wait: Dialog, message: &str) -> Result<()> {
        ensure!(!self.state.age.saves.waiting(), "nested AGE message box");
        let (title, buttons, cancel) = match &wait {
            Dialog::Picker(_) => bail!("AGE picker requires a list and input field"),
            Dialog::Diagnostic => ("エラーが発生しました", json!([{"id":1,"label":"OK"}]), 1),
            Dialog::Replace(_) => (
                "確認",
                json!([{"id":1,"label":"はい"},{"id":2,"label":"いいえ"}]),
                2,
            ),
        };
        let payload = json!({"ui":[{"op":"open_dialog","dialog":{
            "id":DIALOG_ID,"title":title,"message":message,"buttons":buttons,
            "default":1,"cancel":cancel,"font":"default","text_size":20
        }}]});
        h.submit_engine(self.id, 1, &serde_json::to_vec(&payload)?)?;
        self.state.age.saves.dialog = Some(wait);
        Ok(())
    }

    pub(super) fn age_save_ready(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        let profile = self.profile.as_mut().context("missing AGE profile")?;
        if let Some(dir) = self.catalog.get() {
            self.flush |= dir.drain_opened(&mut profile.opened)?;
        }
        self.state.age.saves.tick(
            h.now_ms(),
            (self.state.ops == 0).then_some(profile.play_seconds),
        );
        if !self.state.age.saves.waiting() {
            return Ok(true);
        }
        if let Some(Dialog::Picker(picker)) = &mut self.state.age.saves.dialog {
            let dir = self.catalog.get().context("lost AGE catalog in picker")?;
            if let Some(value) = picker.poll(h, self.id, dir)? {
                let out = picker.out;
                self.state.age.saves.dialog = None;
                self.state.put(out, value)?;
            }
            return Ok(false);
        }
        let reply = h.query_engine(self.id, EngineQuery::DialogEvents)?;
        let Some(yes) = dialog_result(&reply, self.id)? else {
            return Ok(false);
        };
        h.submit_engine(
            self.id,
            1,
            &serde_json::to_vec(&json!({"ui":[{"op":"close_dialog","id":DIALOG_ID}]}))?,
        )?;
        match self.state.age.saves.dialog.take().unwrap() {
            Dialog::Picker(_) => unreachable!(),
            Dialog::Diagnostic => self.state.age.saves.dismissed(),
            Dialog::Replace(mut job) => {
                if yes {
                    job.replace = true;
                    self.age_save_request(h, Request::Disk(job))?;
                } else {
                    self.state.put(job.status, 1)?;
                }
            }
        }
        // Do not feed the acknowledgement to the underlying game.
        Ok(false)
    }

    pub(super) fn age_save_request(
        &mut self,
        h: &mut dyn HostServices,
        req: Request,
    ) -> Result<bool> {
        let catalog = self.catalog.clone();
        let dir = catalog.get();
        match req {
            Request::Picker(out, name, filter, initial) => {
                ensure!(!self.state.age.saves.waiting(), "nested AGE picker");
                let mut picker = Picker::new(
                    dir.context("AGE picker needs a catalog")?,
                    out,
                    &name,
                    &filter,
                    initial,
                    self.config.canvas,
                )?;
                picker.open(h, self.id)?;
                self.state.age.saves.dialog = Some(Dialog::Picker(picker));
            }
            Request::StoreRange(range) => {
                let profile = self.profile.as_mut().context("missing AGE profile")?;
                store_range(profile, &self.state, range);
                self.flush = true;
                return Ok(true);
            }
            Request::Seen(out, id) => {
                let profile = self.profile.as_ref().context("missing AGE profile")?;
                let seen = dir
                    .context("AGE catalog required")?
                    .seen(&profile.opened, id)?;
                self.state.put(out, i32::from(seen))?;
                return Ok(true);
            }
            Request::Diagnostic(at) => {
                let name = match dir {
                    Some(d) => d.member_name(self.state.module)?,
                    None => self.config.entry.clone(),
                };
                let msg = self
                    .state
                    .age
                    .saves
                    .message(&name, at, self.state.frames.len());
                self.age_dialog(h, Dialog::Diagnostic, &msg)?;
            }
            Request::Disk(job) => {
                let dir = dir.context("AGE save needs a SYS3/4 catalog")?;
                let image = if job.op == 0x1ae {
                    self.bitmaps.get(&(job.other as u32)).cloned()
                } else {
                    None
                };
                let capture = match job.capture(&self.state, dir) {
                    Ok(value) => value,
                    Err(e) => {
                        eprintln!("AGE cannot capture slot {}: {e:#}", job.file);
                        self.state
                            .put(job.status, if job.op == 0xaa { 4 } else { 1 })?;
                        return Ok(true);
                    }
                };
                let fs = h.storage(self.id)?;
                self.pending = Some(
                    self.pool
                        .as_ref()
                        .context("missing AGE save worker")?
                        .spawn(move |_| {
                            let dir = catalog.get().context("lost AGE catalog")?;
                            Ok(Loaded::AgeSave(job.execute(&*fs, dir, capture, image)?))
                        })?,
                );
            }
        }
        Ok(false)
    }

    pub(super) fn age_save_complete(
        &mut self,
        h: &mut dyn HostServices,
        result: Completed,
    ) -> Result<()> {
        match result {
            Completed::Status(key, status) => self.state.put(key, status)?,
            Completed::Saved(key) => {
                self.state.put(key, 0)?;
                self.flush = true;
            }
            Completed::Confirm(job) => {
                self.age_dialog(
                    h,
                    Dialog::Replace(job),
                    "互換性のないセーブデータです。上書きしますか？",
                )?;
            }
            Completed::Metadata(status, keys, values) => {
                for (key, value) in keys.into_iter().zip(values) {
                    self.state.put(key, value)?;
                }
                self.state.put(status, 0)?;
            }
            Completed::Thumbnail(status, slot, image) => {
                self.free_surfaces(h, slot, slot)?;
                self.replace_pixels(h, slot, image)?;
                self.state.put(status, 0)?;
            }
            Completed::Load(load) => {
                if load.restore_scene {
                    if load.release {
                        // Native release guards keep the compositor's three surfaces.
                        self.free_surfaces(h, 0, 35)?;
                        self.free_surfaces(h, 39, 999)?;
                    }
                    for slot in load.reloads() {
                        self.free_surfaces(h, slot, slot)?;
                    }
                    for channel in load.reloaded_sfx() {
                        self.fades[channel as usize] = Default::default();
                        self.muted_samples &= !(1u64 << channel);
                        if self.samples.remove(&channel).is_some() || self.audio.is_pending(channel)
                        {
                            self.audio.stop(h, channel, 0.)?;
                        }
                    }
                    let retained = std::mem::take(&mut self.ds);
                    if self.bgm.take().is_some()
                        || retained.music.is_some()
                        || self.audio.is_pending(11)
                    {
                        self.audio.stop(h, 11, 0.)?;
                    }
                }
                if load.full {
                    self.program = None;
                    self.fresh = false;
                    self.pass = None;
                    self.mask_movie = None;
                }
                self.state.age.saves.tick(h.now_ms(), None);
                load.apply(&mut self.state)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_save_profile_range_includes_missing_and_replaced_cells() {
        let mut profile = Profile::default();
        let mut state = State::default();
        state.ints.extend([(1, 111), (2, -2), (4, 44), (5, 55)]);
        profile.ints.extend([(1, 12), (3, 33)]);
        store_range(&mut profile, &state, 2..5);
        assert_eq!(
            profile.ints,
            BTreeMap::from([(1, 12), (2, -2), (3, 0), (4, 44)])
        );
    }

    #[test]
    fn age_dialog_waits_for_its_owner_and_widget() {
        let owner = ClientId(3);
        for (id, widget, expected) in [
            (4, DIALOG_ID, None),
            (3, 1, None),
            (3, DIALOG_ID, Some(false)),
        ] {
            let bytes = serde_json::to_vec(
                &json!([{"kind":"dialog_result","widget":{"owner":id,"id":widget},"value":2}]),
            )
            .unwrap();
            assert_eq!(dialog_result(&bytes, owner).unwrap(), expected);
        }
        assert_eq!(dialog_result(b"[]", owner).unwrap(), None);
    }
}
