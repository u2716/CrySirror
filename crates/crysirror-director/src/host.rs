// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::image_processing::{ImageJob, ImageProcessState};
use crysirror_core::service::{CivilTimeQuery, CivilTimeState, ClientStorage};

pub fn valid_leaf(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && !s.contains(['/', ':', '\\'])
        && !s.chars().any(char::is_control)
        && [".dir", ".dxr"]
            .iter()
            .any(|e| s.to_ascii_lowercase().ends_with(e))
}
pub fn sibling(path: &VfsPath, leaf: &str) -> Result<VfsPath> {
    ensure!(
        !leaf.is_empty()
            && leaf.len() <= 255
            && !leaf.contains(['/', ':', '\\'])
            && !leaf.chars().any(char::is_control),
        "expected a sibling movie name"
    );
    let rel = path.relative();
    Ok(VfsPath::new(
        Mount::Asset,
        &match rel.rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{leaf}"),
            None => leaf.into(),
        },
    )?)
}
pub fn load(
    store: &dyn ClientStorage,
    path: &VfsPath,
    cancel: &crysirror_tasks::Cancellation,
) -> Result<Movie> {
    let file = store
        .open_asset(path)
        .with_context(|| format!("opening Director movie {}", path.relative()))?;
    let mut m = Movie::load(&*file, cancel)?;
    m.name = path
        .relative()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    if m.config.version < 0x4b1 && !m.name.eq_ignore_ascii_case("shared.dir") {
        for leaf in ["SHARED.DIR", "Shared.dir", "shared.dir"] {
            let shared = sibling(path, leaf)?;
            let Ok(file) = store.open_asset(&shared) else {
                continue;
            };
            let library = Movie::load(&*file, cancel).context("Director shared cast")?;
            ensure!(
                library.config.version < 0x4b1,
                "shared cast version mismatch"
            );
            m.lingo.import(library.lingo)?;
            let mut hash = blake3::Hasher::new();
            hash.update(m.id.as_bytes());
            hash.update(library.id.as_bytes());
            m.id = hash.finalize().to_hex().to_string();
            break;
        }
    }
    Ok(m)
}

#[derive(Default)]
pub struct Services {
    clock: Option<Box<dyn CivilTimeQuery>>,
    sampled: Option<u64>,
    capture: Option<(String, ImageJob)>,
    writing: Option<Task<()>>,
}
impl Services {
    pub fn busy(&self) -> bool {
        self.writing.is_some() || self.capture.is_some()
    }
    pub fn clock(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        now: u64,
        s: &mut State,
    ) -> Result<bool> {
        if s.civil.is_some() && self.sampled.is_some_and(|at| now.saturating_sub(at) < 1000) {
            return Ok(true);
        }
        if self.clock.is_none() {
            self.clock = Some(h.begin_civil_time(id)?)
        }
        match self.clock.as_mut().unwrap().poll()? {
            CivilTimeState::Pending => return Ok(s.civil.is_some()),
            CivilTimeState::Ready(t) => {
                s.civil = Some(t);
                self.sampled = Some(now)
            }
            CivilTimeState::Failed(msg) => bail!("Director clock: {msg}"),
        }
        self.clock = None;
        Ok(true)
    }
    pub fn request(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        m: &Movie,
        name: String,
    ) -> Result<()> {
        ensure!(!self.busy(), "Director capture in progress");
        self.capture = Some((
            format!("director-{}-{name}.png", &m.id[..20]),
            h.begin_frame_capture(id)?,
        ));
        Ok(())
    }
    pub fn poll(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        pool: &TaskPool,
    ) -> Result<bool> {
        if let Some((name, job)) = &mut self.capture {
            match job.poll()? {
                ImageProcessState::Pending => return Ok(false),
                ImageProcessState::Failed(msg) => bail!("Director capture: {msg}"),
                ImageProcessState::Ready(img) => {
                    ensure!(img.client() == id, "unexpected capture owner");
                    let path = VfsPath::new(Mount::Save, name)?;
                    let store = h.storage(id)?;
                    self.writing = Some(pool.spawn(move |cancel| {
                        cancel.check()?;
                        let [w, h] = img.size();
                        let png = crysirror_image::encode_png_quick_pixels(w, h, &img.rgba())?;
                        cancel.check()?;
                        store.write_atomic(&path, &png)?;
                        Ok(())
                    })?);
                }
            }
            self.capture = None;
        }
        if let Some(task) = &mut self.writing {
            if task.try_take()?.is_none() {
                return Ok(false);
            }
            self.writing = None;
        }
        Ok(true)
    }
}
