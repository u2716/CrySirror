// SPDX-License-Identifier: MPL-2.0
//! One external Director movie channel per timeline. Child timelines have independent
//! playheads. They share named scalar globals, not Lnam indices or heaps.
use super::*;
use crysirror_core::service::ClientStorage;
use lingo::Value;

pub const MAX_DEPTH: usize = 4;

#[derive(Serialize, Deserialize)]
pub struct Clip {
    pub channel: u16,
    source: String,
    pub leaf: String,
    identity: Option<String>,
    pub state: State,
}
impl Clip {
    pub fn valid(&self) -> bool {
        (1..=1024).contains(&self.channel)
            && host::valid_leaf(&self.source)
            && host::valid_leaf(&self.leaf)
            && self
                .identity
                .as_ref()
                .is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            && std::iter::successors(Some(self), |c| c.state.child.as_deref())
                .take(MAX_DEPTH + 1)
                .count()
                <= MAX_DEPTH
    }
}

pub struct Active {
    pub path: String,
    pub movie: Movie,
    pub stage: stage::Stage,
    pub next: Box<Player>,
    globals: Vec<(u16, u16)>,
}
pub fn load(
    store: &dyn ClientStorage,
    parent: &VfsPath,
    leaf: &str,
    cancel: &crysirror_tasks::Cancellation,
) -> Result<(Movie, stage::Stage)> {
    ensure!(host::valid_leaf(leaf), "invalid Director movie leaf");
    let path = host::sibling(parent, leaf)?;
    let path = if store.exists(&path) {
        path
    } else {
        let (stem, ext) = leaf.rsplit_once('.').context("no movie extension")?;
        let mut found = None;
        for alt in [ext.to_ascii_lowercase(), ext.to_ascii_uppercase()] {
            let candidate = host::sibling(parent, &format!("{stem}.{alt}"))?;
            if store.exists(&candidate) {
                found = Some(candidate);
                break;
            }
        }
        found.with_context(|| format!("linked Director movie {leaf} not found"))?
    };
    ensure!(
        !parent.relative().eq_ignore_ascii_case(path.relative()),
        "recursive movie link"
    );
    let movie = host::load(store, &path, cancel)?;
    let stage = stage::Stage::prepare(&movie, cancel)?;
    Ok((movie, stage))
}

#[derive(Default)]
pub struct Player {
    pub active: Option<Active>,
    job: Option<Task<(Movie, stage::Stage)>>,
    pending: bool,
}
fn transfer(from: &State, to: &mut State, a: u16, b: u16) -> Result<()> {
    if let Some(value) = from.globals.get(&a) {
        ensure!(
            matches!(
                value,
                Value::Int(_)
                    | Value::Text(_)
                    | Value::Symbol(_)
                    | Value::Void
                    | Value::Point(_)
                    | Value::Rect(_)
            ),
            "object global cannot cross movie heaps"
        );
        to.globals.insert(b, value.clone());
    }
    Ok(())
}
pub fn resolve(m: &Movie, s: &State) -> Result<Option<(u16, String, [i32; 4])>> {
    let mut selected = None;
    for sp in s.sprites(m).values() {
        if sp.kind != 16
            || !m.is_link(sp.member)
            || s.overrides
                .get(&sp.channel)
                .is_some_and(|v| v.kind == Some(0))
        {
            continue;
        }
        let Some(rect) = s.rect(sp) else { continue };
        ensure!(selected.is_none(), "multiple active nested Director movies");
        let leaf = match s.links.get(&sp.member) {
            Some(leaf) => leaf.clone(),
            None => media::linked_path(&m.cast[&sp.member])?,
        };
        ensure!(host::valid_leaf(&leaf), "invalid nested Director filename");
        selected = Some((sp.channel, leaf, rect));
    }
    Ok(selected)
}
impl Player {
    pub fn loading(&self) -> bool {
        self.pending || self.job.is_some() || self.active.as_ref().is_some_and(|a| a.next.loading())
    }
    pub fn stop(&mut self, h: &mut dyn HostServices, client: ClientId) -> Result<()> {
        if let Some(active) = self.active.as_mut() {
            active.next.stop(h, client)?;
            active.stage.stop(h, client)?;
        }
        *self = Self::default();
        Ok(())
    }
    pub fn calendar(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| a.movie.lingo.uses_calendar() || a.next.calendar())
    }
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        parent: &Movie,
        s: &mut State,
        h: &mut dyn HostServices,
        client: ClientId,
        path: &VfsPath,
        pool: &TaskPool,
        dt: u64,
        mut input: InputFrame,
        budget: &mut u32,
        ancestors: &mut Vec<String>,
        restoring: bool,
    ) -> Result<bool> {
        self.pending = false;
        let Some((channel, source, [x, y, w, height])) = resolve(parent, s)? else {
            ensure!(
                !restoring || s.child.is_none(),
                "stale nested movie snapshot"
            );
            if s.child.take().is_some() {
                s.changed = true;
            }
            ensure!(
                !restoring || self.active.is_none(),
                "stale child during restore"
            );
            self.stop(h, client)?;
            return Ok(true);
        };
        ensure!(
            ancestors.len() <= MAX_DEPTH,
            "nested Director movie depth limit"
        );
        let same = s
            .child
            .as_ref()
            .is_some_and(|c| c.channel == channel && c.source == source);
        ensure!(
            !restoring || same,
            "nested movie channel or source mismatch"
        );
        if !same {
            self.stop(h, client)?;
        }
        let mut clip = s
            .child
            .take()
            .filter(|c| c.channel == channel && c.source == source)
            .unwrap_or_else(|| {
                Box::new(Clip {
                    channel,
                    leaf: source.clone(),
                    source,
                    identity: None,
                    state: State::default(),
                })
            });
        ensure!(
            !ancestors.iter().any(|a| a.eq_ignore_ascii_case(&clip.leaf)),
            "recursive movie link {}",
            clip.leaf
        );
        if self.active.as_ref().is_none_or(|a| a.path != clip.leaf) {
            if let Some(task) = &mut self.job {
                let Some((movie, stage)) = task.try_take()? else {
                    s.child = Some(clip);
                    return Ok(false);
                };
                self.job = None;
                ensure!(
                    clip.identity.as_ref().is_none_or(|v| v == &movie.id)
                        && clip.state.valid(&movie),
                    "nested movie state or content mismatch"
                );
                clip.identity = Some(movie.id.clone());
                let globals = parent.lingo.common_globals(&movie.lingo);
                self.active = Some(Active {
                    path: clip.leaf.clone(),
                    movie,
                    stage,
                    globals,
                    next: Default::default(),
                });
                s.changed = true;
                input = InputFrame::default();
            } else {
                let store = h.storage(client)?;
                let leaf = clip.leaf.clone();
                let root = path.clone();
                self.stop(h, client)?;
                self.job = Some(pool.spawn(move |cancel| load(&*store, &root, &leaf, &cancel))?);
                s.child = Some(clip);
                return Ok(false);
            }
        }
        let active = self.active.as_mut().context("nested movie not ready")?;
        let child = &mut clip.state;
        let movie = &active.movie;

        let [cw, ch] = movie.config.size;
        let axis = |p: i32, origin: i32, size: i32, n: u32| {
            let delta = i64::from(p) - i64::from(origin);
            if p < 0 || delta < 0 || delta >= i64::from(size) {
                -1
            } else {
                (delta * i64::from(n) / i64::from(size)) as i32
            }
        };
        input.pointer_x = axis(input.pointer_x, x, w, cw);
        input.pointer_y = axis(input.pointer_y, y, height, ch);
        if input.pointer_x < 0 || input.pointer_y < 0 {
            input.buttons_pressed &= !buttons::MOUSE_LEFT;
            if !child.down {
                input.buttons_down &= !buttons::MOUSE_LEFT;
            }
        }
        let old = child.frame;
        child.civil = s.civil;
        if !restoring && !active.next.loading() {
            if movie.lingo.uses_calendar() && child.civil.is_none() {
                self.pending = true;
                s.child = Some(clip);
                return Ok(false);
            }
            for &(a, b) in &active.globals {
                transfer(s, child, a, b)?;
            }
            child.advance(movie, dt, input, budget)?;
        }
        ensure!(
            child.capture.is_none() && child.save_movie.is_none() && child.files.closed.is_empty(),
            "nested movie external operation"
        );
        if child.changed {
            child.update_stage(movie)
        }
        s.changed |= child.changed || child.frame != old;

        if let Some((leaf, frame)) = child.next_movie.take() {
            for &(a, b) in &active.globals {
                transfer(child, s, b, a)?;
            }
            clip.leaf = leaf;
            clip.identity = None;
            *child = State::default();
            child.next = Some(frame);
            self.stop(h, client)?;
            self.pending = true;
            s.changed = true;
            s.child = Some(clip);
            return Ok(false);
        }
        if movie.has_links || child.child.is_some() {
            ancestors.push(clip.leaf.clone());
            let ready = active.next.step(
                movie, child, h, client, path, pool, dt, input, budget, ancestors, restoring,
            )?;
            ancestors.pop();
            s.changed |= child.changed;
            if !ready {
                s.child = Some(clip);
                return Ok(false);
            }
        }
        if !restoring {
            for &(a, b) in &active.globals {
                transfer(child, s, b, a)?;
            }
        }
        child.changed = false;
        s.child = Some(clip);
        Ok(true)
    }
}
