// SPDX-License-Identifier: MPL-2.0
#![forbid(unsafe_code)]
mod field;
mod host;
mod lingo;
mod media;
mod movie;
mod nested;
mod ole_bitmap;
mod pict;
mod stage;
mod win_ink;
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{HostServices, InputFrame, buttons},
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Task, TaskPool};
use lingo::State;
use movie::Movie;
pub use movie::probe;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Director movie relative to the asset root.
    pub movie: String,
}
pub fn validate(spec: &ClientSpec) -> Result<VfsPath> {
    ensure!(
        spec.program.is_empty(),
        "Director expects an original movie"
    );
    let cfg: Config = serde_json::from_value(spec.config.clone())?;
    Ok(VfsPath::new(Mount::Asset, &cfg.movie)?)
}
pub fn register(r: &mut AdapterRegistry) -> Result<()> {
    r.register("director", Arc::new(Factory))
}
struct Factory;
impl VmFactory for Factory {
    fn create(&self, id: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        Ok(Box::new(Player {
            id,
            path: validate(spec)?,
            pool: TaskPool::new("director", 1, 2)?,
            job: None,
            saving: None,
            services: Default::default(),
            nested: Default::default(),
            restoring: false,
            detach: false,
            ready: None,
            state: State::default(),
            last: None,
        }))
    }
}
struct Player {
    id: ClientId,
    path: VfsPath,
    pool: TaskPool,
    job: Option<Task<(Movie, stage::Stage)>>,
    saving: Option<Task<()>>,
    services: host::Services,
    nested: nested::Player,
    restoring: bool,
    detach: bool,
    ready: Option<(Movie, stage::Stage)>,
    state: State,
    last: Option<u64>,
}
impl VmAdapter for Player {
    fn engine_id(&self) -> &'static str {
        "director"
    }
    fn preparation_pending(&self) -> bool {
        self.ready.is_none()
    }
    fn instruction_budget(&self) -> u32 {
        50_000
    }
    fn snapshot_schema(&self) -> u32 {
        2
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(h, input, budget)
            .map_err(|e| Error::Io(format!("Director: {e:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        let (m, _) = self
            .ready
            .as_ref()
            .ok_or(Error::Invalid("Director loading"))?;
        if self.nested.loading() || self.restoring || self.saving.is_some() || self.services.busy()
        {
            return Err(Error::Invalid("Director operation pending"));
        }
        let bytes = serde_json::to_vec(&(&m.id, &self.state))
            .map_err(|_| Error::Invalid("Director state"))?;
        if bytes.len() > 1 << 20 {
            return Err(Error::Invalid("Director snapshot size"));
        }
        Ok(bytes)
    }
    fn restore(&mut self, b: &[u8]) -> crysirror_core::Result<()> {
        if self.saving.is_some() || self.services.busy() {
            return Err(Error::Invalid("Director save pending"));
        }
        if b.len() > 1 << 20 {
            return Err(Error::Invalid("Director snapshot size"));
        }
        let (m, stage) = self
            .ready
            .as_mut()
            .ok_or(Error::Invalid("Director loading"))?;
        let (key, state): (String, State) =
            serde_json::from_slice(b).map_err(|_| Error::Invalid("Director snapshot"))?;
        if key != m.id || !state.valid(m) {
            return Err(Error::Invalid("Director movie or frame mismatch"));
        }
        stage.invalidate();
        // Restore runs without a host handle. Release old channels on the
        // first host tick, before allocating new voices or advancing Score.
        self.detach = true;
        self.restoring = true;
        self.state = state;
        self.last = None;
        Ok(())
    }
    fn diagnostics(&self) -> Vec<u8> {
        let s = &self.state;
        fn clip(c: &nested::Clip) -> serde_json::Value {
            json!({
                "name":c.leaf, "frame":c.state.frame+1,
                "click":c.state.click, "events":c.state.events,
                "child":c.state.child.as_deref().map(clip)
            })
        }
        json!({
            "child":s.child.as_deref().map(clip),
            "frame":s.frame+1,
            "frames":self.ready.as_ref().map(|(m,_)|m.frames.len()),
            "sprites":self.ready.as_ref().map(|(m,_)|m.frames[s.frame].sprites.len()),
            "click_on":s.click,"handlers":s.events,"paused":s.paused,"put":s.output
        })
        .to_string()
        .into_bytes()
    }
}
impl Player {
    fn tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        mut budget: u32,
    ) -> Result<VmYield> {
        let now = h.now_ms();
        let wait = VmYield::WaitUntil(now.saturating_add(1));
        if let Some(task) = &mut self.saving {
            if task.try_take()?.is_none() {
                return Ok(wait);
            }
            self.saving = None;
            self.last = Some(now);
        }
        if self.ready.is_none() {
            if let Some(job) = &mut self.job {
                if let Some(data) = job.try_take()? {
                    self.ready = Some(data);
                    self.job = None;
                }
            } else {
                let store = h.storage(self.id)?;
                let path = self.path.clone();
                self.job = Some(self.pool.spawn(move |cancel| {
                    let m = host::load(&*store, &path, &cancel)?;
                    let stage = stage::Stage::prepare(&m, &cancel)?;
                    Ok((m, stage))
                })?);
            }
            return Ok(wait);
        }
        let (m, stage) = self.ready.as_mut().unwrap();
        if self.detach {
            self.nested.stop(h, self.id)?;
            stage.stop(h, self.id)?;
            self.detach = false;
        }
        if !self.services.poll(h, self.id, &self.pool)? {
            return Ok(wait);
        }
        if (m.lingo.uses_calendar() || self.nested.calendar())
            && !self.services.clock(h, self.id, now, &mut self.state)?
        {
            return Ok(wait);
        }
        let dt = now.saturating_sub(self.last.replace(now).unwrap_or(now));
        let s = &mut self.state;
        if !self.restoring && !self.nested.loading() {
            s.advance(m, dt, input, &mut budget)?;
            ensure!(
                s.next_movie.is_none(),
                "switching the root Director movie is unsupported"
            );
        }
        if let Some(changes) = s.save_movie.take() {
            let store = h.storage(self.id)?;
            let path = self.path.clone();
            let dest = VfsPath::new(Mount::Save, &format!("director-{}-movie.dir", &m.id[..20]))?;
            self.saving = Some(self.pool.spawn(move |cancel| {
                cancel.check()?;
                let file = store.open_asset(&path)?;
                let bytes = movie::save::encode(&*file, &changes)?;
                cancel.check()?;
                store.write_atomic(&dest, &bytes)?;
                Ok(())
            })?);
        }
        for (file, bytes) in std::mem::take(&mut s.files.closed) {
            let path = VfsPath::new(Mount::Save, &format!("director-{}-{file}", &m.id[..20]))?;
            h.storage(self.id)?.write_atomic(&path, &bytes)?;
        }
        if s.starting && !self.restoring {
            return Ok(wait);
        }
        if s.changed {
            s.update_stage(m)
        }
        if (s.child.is_some() || m.has_links)
            && !self.nested.step(
                m,
                s,
                h,
                self.id,
                &self.path,
                &self.pool,
                dt,
                input,
                &mut budget,
                &mut vec![
                    self.path
                        .relative()
                        .rsplit('/')
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                ],
                self.restoring,
            )?
        {
            return Ok(wait);
        }
        stage.present(m, s, h, self.id, self.nested.active.as_mut())?;
        stage.observe(m, s, h, self.id, self.nested.active.as_ref())?;
        self.restoring = false;
        if let Some(name) = s.capture.take() {
            self.services.request(h, self.id, m, name)?;
        }
        s.changed = false;
        Ok(
            if s.stopped && self.saving.is_none() && !self.services.busy() {
                VmYield::Halted
            } else {
                wait
            },
        )
    }
}
impl State {
    fn spans(
        &mut self,
        m: &Movie,
        old: Option<usize>,
        dest: usize,
        budget: &mut u32,
    ) -> Result<()> {
        if m.config.version < 0x4c2 {
            return Ok(());
        }
        let previous = old.map(|n| &m.frames[n]);
        let next = &m.frames[dest];
        let scripts = |span: &u32| m.behaviors.get(span).map(Vec::as_slice).unwrap_or_default();
        if let Some(prev) = previous {
            if prev.span != next.span {
                self.behavior(m, prev.action, prev.span, "endsprite", budget)?;
            }
            for sprite in &prev.sprites {
                if next
                    .sprites
                    .iter()
                    .any(|s| s.channel == sprite.channel && s.span == sprite.span)
                {
                    continue;
                }
                for &id in scripts(&sprite.span) {
                    self.behavior(m, id, sprite.span, "endsprite", budget)?;
                }
            }
        }
        self.frame = dest;
        if previous.is_none_or(|p| p.span != next.span) && next.action != 0 {
            self.behavior(m, next.action, next.span, "new", budget)?;
            self.behavior(m, next.action, next.span, "beginsprite", budget)?;
        }
        for sprite in &next.sprites {
            if previous.is_some_and(|prev| {
                prev.sprites
                    .iter()
                    .any(|s| s.channel == sprite.channel && s.span == sprite.span)
            }) {
                continue;
            }
            for &id in scripts(&sprite.span) {
                self.behavior(m, id, sprite.span, "new", budget)?;
                self.behavior(m, id, sprite.span, "beginsprite", budget)?;
            }
        }
        self.frame_event(m, "prepareframe", budget)
    }
    fn enter(&mut self, m: &Movie, budget: &mut u32) -> Result<()> {
        let f = &m.frames[self.frame];
        if m.config.version < 0x4c2 {
            // Explicit Score entries and jumps across rate boundaries take
            // precedence over scripted overrides. Delay/click cues never
            // become the inherited frame rate.
            if f.tempo != 0 || f.cached_fps != self.tempo {
                self.puppet_tempo = None;
            }
            self.tempo = if f.tempo != 0 {
                f.tempo
            } else {
                self.puppet_tempo.unwrap_or(f.cached_fps)
            };
        } else {
            // D6+ keeps the last rate, but a wait only applies to its own frame.
            self.tempo = f.tempo;
            if f.tempo == 246 {
                ensure!(
                    (1..=120).contains(&f.tempo_cue),
                    "invalid Score rate {}",
                    f.tempo_cue
                );
                self.frame_rate = f.tempo_cue;
            }
        }
        if (1..=120).contains(&self.tempo) {
            self.frame_rate = self.tempo.into()
        }
        self.begin_frame(m, budget)
    }
    fn mouse_event(&mut self, m: &Movie, hit: u16, event: &str, budget: &mut u32) -> Result<()> {
        let f = &m.frames[self.frame];
        let mut target = 0;
        if let Some(sprite) = self.sprites(m).get(&hit) {
            if let Some(ids) = m.behaviors.get(&sprite.span) {
                self.stop_event = false;
                let mut handled = false;
                for &id in ids {
                    handled |= self.behavior(m, id, sprite.span, event, budget)?;
                    if self.stop_event {
                        break;
                    }
                }
                if handled {
                    return Ok(());
                }
            }
            target = if sprite.script != 0 {
                sprite.script
            } else {
                sprite.member
            };
        }
        self.dispatch(m, event, &[target, f.action], budget)
    }
    fn advance(&mut self, m: &Movie, dt: u64, input: InputFrame, budget: &mut u32) -> Result<()> {
        if self.stopped {
            return Ok(());
        }
        self.ticks = self.ticks.saturating_add(dt);
        let resuming = self.pending();
        self.continue_frame(m, budget)?;
        if resuming && (!self.starting || self.pending()) {
            return Ok(());
        }
        if !self.started {
            self.started = true;
            self.dispatch(m, "preparemovie", &[], budget)?;
            self.spans(m, None, 0, budget)?;
            self.starting = true;
            self.dispatch(m, "startmovie", &[], budget)?;
            if self.pending() {
                return Ok(());
            }
        }
        if self.starting {
            self.starting = false;
            self.frame = self.next.take().unwrap_or(0);
            self.enter(m, budget)?;
            if self.pending() {
                return Ok(());
            }
        }
        let f = &m.frames[self.frame];
        self.mouse = [input.pointer_x, input.pointer_y];
        let pressed = input.buttons_pressed & buttons::MOUSE_LEFT != 0;
        let held = input.buttons_down & buttons::MOUSE_LEFT != 0;
        let active = self.sprites(m);
        let hit = active
            .values()
            .rev()
            .find(|s| {
                if s.script == 0
                    && !m.lingo.watches_mouse(s.member)
                    && !m.behaviors.contains_key(&s.span)
                    && !s.editable
                    && !matches!(s.kind, 8..=10)
                    && !m
                        .cast
                        .get(&s.member)
                        .is_some_and(|c| s.kind == 16 && c[6] == 7)
                {
                    return false;
                }
                let Some([x, y, w, h]) = self.rect(s) else {
                    return false;
                };
                (x..x + w).contains(&self.mouse[0]) && (y..y + h).contains(&self.mouse[1])
            })
            .map_or(0, |s| s.channel);
        if pressed || (held && !self.down) {
            self.click = hit;
            self.last_click = self.ticks;
            self.down = true;
            self.mouse_event(m, hit, "mousedown", budget)?;
        }
        if self.down && !held {
            self.down = false;
            if m.config.version < 0x4c2 {
                // Classic Director dispatches to the release location. An
                // empty release retains clickOn but falls back to the frame.
                if self.click != 0 && hit != 0 {
                    self.click = hit;
                    self.last_click = self.ticks;
                }
                self.mouse_event(m, if self.click == 0 { 0 } else { hit }, "mouseup", budget)?;
            } else if hit == self.click {
                self.mouse_event(m, hit, "mouseup", budget)?;
            } else {
                self.mouse_event(m, self.click, "mouseupoutside", budget)?;
            }
        }
        if input.buttons_pressed & !buttons::MOUSE_LEFT != 0 {
            self.dispatch(m, "keydown", &[f.action], budget)?
        }
        self.dispatch(m, "idle", &[f.action], budget)?;
        if self.paused || self.stopped {
            return Ok(());
        }
        // One authored frame per presentation, retaining fractional milliseconds.
        let classic = m.config.version < 0x4c2;
        let tempo = if classic {
            self.tempo
        } else {
            self.puppet_tempo.unwrap_or(self.tempo)
        };
        let rate = if self.frame_rate == 0 {
            m.config.fps
        } else {
            self.frame_rate
        };
        let interval = match tempo {
            0 => 1_000_000 / u64::from(rate.max(1)),
            1..=120 => 1_000_000 / u64::from(tempo),
            128 if classic => {
                if !pressed && input.buttons_pressed == 0 {
                    return Ok(());
                }
                0
            }
            196..=255 if classic => u64::from(256 - u16::from(tempo)) * 1_000_000,
            // Reserved classic control values are due at the next update.
            121..=127 if classic => 0,
            246 if !classic => 1_000_000 / u64::from(rate.max(1)),
            247 if !classic => u64::from(m.frames[self.frame].tempo_cue) * 1_000_000,
            248 if !classic => {
                if !pressed {
                    return Ok(());
                }
                0
            }
            _ => bail!("unsupported tempo wait {tempo}"),
        };
        self.elapsed = self.elapsed.saturating_add(dt.saturating_mul(1000));
        if self.next.is_none() && self.elapsed < interval {
            return Ok(());
        }
        self.elapsed = self.elapsed.saturating_sub(interval).min(interval);
        self.frame_event(m, "exitframe", budget)?;
        if self.paused || self.stopped {
            return Ok(());
        }
        self.update_stage(m);
        let dest = self
            .next
            .take()
            .unwrap_or((self.frame + 1) % m.frames.len());
        if dest != self.frame || m.config.version >= 0x500 {
            let mut reset = false;
            self.overrides.retain(|ch, v| {
                if v.puppet || dest == self.frame && !v.released {
                    return true;
                }
                reset = true;
                // D7+ returns released channels to the Score on a same-frame go.
                // Empty channels retain their last constrain/rollOver bounds.
                if dest == self.frame
                    && v.member.is_some()
                    && !f.sprites.iter().any(|s| s.channel == *ch)
                {
                    *v = lingo::Override {
                        member: Some(0),
                        ..Default::default()
                    };
                    true
                } else {
                    false
                }
            });
            self.changed |= reset;
            if reset {
                self.update_stage(m)
            }
        }
        self.spans(m, Some(self.frame), dest, budget)?;
        self.frame = dest;
        self.enter(m, budget)
    }
}
#[cfg(test)]
mod tests;
