// SPDX-License-Identifier: MPL-2.0
//! Films: each picture is made out of the one before, on a worker, and what
//! is late is left out.
use super::roll::Rolls;
use crate::{
    files::{Answer, Facts, Files, Halt, Image},
    model::{Film, FilmCode, Object},
};
use anyhow::Result;
use crysirror_core::service::HostServices;
use crysirror_image::rip::blocks;
use crysirror_tasks::{Task, TaskPool};
use std::{collections::BTreeMap, sync::Arc};

/// Pictures that a worker makes at once when it is late.
const RUN: usize = 12;

struct Reel {
    object: Arc<Object>,
    /// The picture that comes next, and the pixels of the one before.
    next: usize,
    rgba: Vec<u8>,
    task: Option<Task<(usize, Vec<u8>)>>,
    shown: Option<Image>,
    /// When its first picture was shown.
    since: Option<u64>,
    used: u64,
}

fn film(object: &Object) -> Option<&Film> {
    match object {
        Object::Film(own) => Some(own),
        _ => None,
    }
}

/// The films that something shows.
#[derive(Default)]
pub(crate) struct Films(BTreeMap<String, Reel>, pub Rolls);

impl Films {
    /// The picture that a film shows now. One that nothing asks for is
    /// forgotten and begins anew the next time.
    pub fn image(&mut self, files: &mut Files, key: &str, now: u64) -> Answer<Option<Image>> {
        if !self.0.contains_key(key) {
            let Some(object) = files.object(key)? else { return Ok(None) };
            if film(&object).is_none_or(|own| own.frames.is_empty()) {
                return Ok(None);
            }
            let own = Reel { object, next: 0, rgba: vec![], task: None, shown: None, since: None, used: now };
            self.0.insert(key.to_owned(), own);
        }
        let Some(own) = self.0.get_mut(key) else { return Ok(None) };
        own.used = now;
        own.shown.clone().map(Some).ok_or(Halt::Wait)
    }
    /// Whether a film has shown its last picture.
    pub fn over(&self, key: &str) -> bool {
        self.0.get(key).is_none_or(|own| film(&own.object).is_none_or(|film| own.next >= film.frames.len() && own.task.is_none()))
    }
    pub fn poll(&mut self, h: &mut dyn HostServices, files: &mut Files, pool: &TaskPool, now: u64) -> Result<()> {
        self.0.retain(|_, own| own.used + 1000 >= now);
        for (key, own) in &mut self.0 {
            let Some(film) = film(&own.object) else { continue };
            if let Some(task) = &mut own.task {
                let Some((next, rgba)) = task.poll_owner()? else { continue };
                own.task = None;
                let size = film.size.map(u32::from);
                let whole = size.map(|n| n as i32);
                let picture = files.upload(h, size, rgba.clone())?;
                own.shown = Some(Image { size: whole, at: [0; 2], picture, facts: Facts::flat(whole) });
                own.since.get_or_insert(now);
                (own.next, own.rgba) = (next, rgba);
            }
            let due = own.since.map_or(1, |since| (now.saturating_sub(since) * u64::from(film.rate) / 100_000) as usize + 1);
            if own.next >= film.frames.len() || own.next >= due {
                continue;
            }
            let Ok(room) = pool.reserve() else { break };
            let until = due.min(film.frames.len()).min(own.next + RUN);
            let (from, mut rgba) = (own.next, std::mem::take(&mut own.rgba));
            let (world, object, key) = (files.world.clone(), own.object.clone(), key.clone());
            own.task = Some(room.spawn(move |cancel| {
                let Object::Film(film) = &*object else { return Ok((until, rgba)) };
                let [w, h] = film.size.map(u32::from);
                for frame in &film.frames[from..until] {
                    cancel.check()?;
                    let data = world.slice(&key, frame.at, frame.size)?;
                    match frame.code {
                        FilmCode::Blocks(code) if frame.whole || rgba.is_empty() => rgba = blocks::whole(&data, w, h, code)?,
                        FilmCode::Blocks(code) => blocks::change(&data, &mut rgba, w, h, code)?,
                        // White, of which more or less shows.
                        FilmCode::Shades => {
                            let shades = data.iter().flat_map(|own| [own & 15, own >> 4]);
                            rgba = shades.flat_map(|own| [255, 255, 255, own * 17]).collect();
                            rgba.resize(w as usize * h as usize * 4, 0);
                        }
                    }
                }
                Ok((until, rgba))
            })?);
        }
        Ok(())
    }
}
