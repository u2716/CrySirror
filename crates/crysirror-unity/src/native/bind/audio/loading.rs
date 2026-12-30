// SPDX-License-Identifier: MPL-2.0
//! Original imported clip load modes and their per-object resource lifetime.
use super::{
    Engine, R,
    clip::Resident,
    host,
    output::{self, Source},
    props,
};
use crate::native::anyhow_err;
use crysirror_tasks::{CapacityExceeded, Task, TaskPool};

#[derive(Default)]
pub(crate) struct PreloadStats {
    waits: u64,
    wait_us: u64,
    pub(super) worker_us: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(crate) multi: u64,
    pub(crate) single: u64,
}

pub(super) struct WorkerTimer(
    pub std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub std::time::Instant,
);

impl Drop for WorkerTimer {
    fn drop(&mut self) {
        self.0.fetch_add(
            self.1.elapsed().as_micros() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

impl PreloadStats {
    pub(crate) fn snapshot(&self) -> [u64; 5] {
        [
            self.waits,
            self.wait_us,
            self.worker_us.load(std::sync::atomic::Ordering::Relaxed),
            self.multi,
            self.single,
        ]
    }
}

impl super::Audio {
    pub(crate) fn residency_report(&self) -> String {
        let mut seen = std::collections::HashSet::new();
        let pcm: usize = self
            .runtime_clips
            .values()
            .filter(|v| seen.insert(v.samples.as_ptr() as usize))
            .map(|v| v.samples.capacity() * std::mem::size_of::<f32>())
            .sum();
        let mut streaming = 0;
        let mut encoded = 0;
        for state in self.imported.values() {
            match state {
                State::Ready(Some(Source::Bank(_))) => streaming += 1,
                State::Ready(Some(Source::Encoded(v)))
                    if seen.insert(v.bytes.as_ptr() as usize) =>
                {
                    encoded += v.bytes.len()
                }
                _ => {}
            }
        }
        format!(
            "audio pcm_clips={} pcm_capacity_bytes={pcm} encoded_bytes={encoded} streaming_clips={streaming}\n",
            self.runtime_clips.len()
        )
    }
}

pub(super) enum Data {
    Pcm(Resident),
    Source(Source),
}

pub(super) enum State {
    Unloaded,
    Queued,
    Loading(Task<Data>),
    Ready(Option<Source>),
    Failed,
}
impl State {
    pub(super) fn source(&self) -> Option<Source> {
        match self {
            Self::Ready(source) => source.clone(),
            _ => None,
        }
    }
}

fn finish(e: &Engine, id: i32, wait: bool) -> R<()> {
    let mut audio = e.audio()?;
    let Some(State::Loading(job)) = audio.imported.get_mut(&id) else {
        return Ok(());
    };
    let result = if wait {
        let Some(State::Loading(job)) = audio.imported.remove(&id) else {
            unreachable!()
        };
        drop(audio);
        let start = crate::native::session::tracing_transitions().then(std::time::Instant::now);
        let result = job.wait().map(Some);
        if let Some(start) = start {
            let mut audio = e.audio()?;
            audio.preload_stats.waits += 1;
            audio.preload_stats.wait_us += start.elapsed().as_micros() as u64;
        }
        result
    } else {
        let result = job.try_take();
        drop(audio);
        result
    };
    let mut audio = e.audio()?;
    let state = match result {
        Ok(None) => return Ok(()),
        Ok(Some(Data::Pcm(pcm))) => {
            audio.runtime_clips.insert(id, pcm);
            State::Ready(None)
        }
        Ok(Some(Data::Source(src))) => State::Ready(Some(src)),
        Err(err) => {
            e.warn(format!("AudioClip {id} load failed: {err:#}"));
            State::Failed
        }
    };
    audio.imported.insert(id, state);
    Ok(())
}

fn submit(e: &Engine, id: i32, wait: bool) -> R<()> {
    let pool = {
        let mut a = e.audio()?;
        if a.sample_workers.is_none() {
            a.sample_workers = Some(TaskPool::serial("unity-samples").map_err(anyhow_err)?);
        }
        a.sample_workers
            .clone()
            .ok_or_else(|| host("clip sample workers"))?
    };
    loop {
        match pool.reserve() {
            Ok(permit) => {
                match output::load_imported(e, id, permit) {
                    Ok(job) => {
                        e.audio()?.imported.insert(id, State::Loading(job));
                    }
                    Err(err) => {
                        e.warn(format!("AudioClip {id} could not be opened: {err:#}"));
                        e.audio()?.imported.insert(id, State::Failed);
                    }
                }
                return Ok(());
            }
            Err(err) if err.is::<CapacityExceeded>() => {
                if !wait {
                    return Ok(());
                }
                let other = e
                    .audio()?
                    .imported
                    .iter()
                    .find_map(|(&k, v)| matches!(v, State::Loading(_)).then_some(k));
                if let Some(k) = other {
                    finish(e, k, true)?;
                } else if let Some(job) = e.audio()?.retired_samples.pop() {
                    let _ = job.wait();
                } else {
                    return Err(anyhow_err(err));
                }
            }
            Err(err) => return Err(anyhow_err(err)),
        }
    }
}

pub(super) fn request(e: &Engine, id: i32, wait: bool) -> R<bool> {
    let wait = wait && !cfg!(target_arch = "wasm32");
    let mut audio = e.audio()?;
    if audio.runtime_clips.contains_key(&id)
        || matches!(audio.imported.get(&id), Some(State::Ready(_)))
    {
        return Ok(true);
    }
    if !matches!(audio.imported.get(&id), Some(State::Loading(_))) {
        audio.imported.insert(id, State::Queued);
        drop(audio);
        submit(e, id, wait)?;
    } else {
        drop(audio);
    }
    finish(e, id, wait)?;
    Ok(!matches!(e.audio()?.imported.get(&id), Some(State::Failed)))
}

pub(super) fn state(e: &Engine, id: i32) -> R<i32> {
    finish(e, id, false)?;
    let audio = e.audio()?;
    Ok(match audio.imported.get(&id) {
        Some(State::Ready(_)) => 2,
        Some(State::Loading(_) | State::Queued) => 1,
        Some(State::Failed) => 3,
        _ if audio.runtime_clips.contains_key(&id) => 2,
        _ => 0,
    })
}

pub(crate) fn preload(e: &Engine, id: i32) -> R<()> {
    let (f, _) = props::component_fields(e, id)?;
    if f.bool("m_PreloadAudioData").unwrap_or(true) {
        request(e, id, !f.bool("m_LoadInBackground").unwrap_or(false))?;
    }
    Ok(())
}

pub(super) fn poll(e: &Engine) -> R<()> {
    e.audio()?
        .retired_samples
        .retain_mut(|job| matches!(job.try_take(), Ok(None)));
    let mut ids: Vec<_> = e
        .audio()?
        .imported
        .iter()
        .filter_map(|(&id, s)| matches!(s, State::Loading(_) | State::Queued).then_some(id))
        .collect();
    ids.sort_unstable();
    for id in ids {
        if matches!(e.audio()?.imported.get(&id), Some(State::Queued)) {
            submit(e, id, false)?;
        }
        finish(e, id, false)?;
    }
    Ok(())
}

pub(super) fn unload(e: &Engine, id: i32) -> R<bool> {
    let (_, file) = props::component_fields(e, id)?;
    if file.is_none() {
        return Ok(false);
    }
    let mut audio = e.audio()?;
    audio.forget_clip(id);
    audio.imported.insert(id, State::Unloaded);
    Ok(true)
}
