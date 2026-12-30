// SPDX-License-Identifier: MPL-2.0
//! Choices by areas of a picture.
use crate::{
    files::{Answer, Image},
    machine::Machine,
    model::{Area, Areas, Object, Pointer},
};
use crysirror_core::service::HostServices;
use crysirror_runtime::classic::sheet::Art;
use serde::{Deserialize, Serialize};

/// Can be chosen, is dark, and is not shown when it cannot be chosen.
pub(crate) const ENABLED: u8 = 1;
pub(crate) const DARK: u8 = 2;
pub(crate) const IGNORED: u8 = 4;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pick {
    pub areas: String,
    pub hover: Option<usize>,
    pub pressed: Option<usize>,
    /// Where choices go while the script runs on.
    pub standing: Option<String>,
}

impl Machine {
    fn areas(&self, key: &str) -> Option<&Areas> {
        match self.world.object(key)? {
            Object::Areas(own) => Some(own),
            _ => None,
        }
    }
    fn area<'a>(&'a self, pointer: &'a Pointer) -> Option<&'a Area> {
        match self.world.at(pointer)? {
            Object::Area(own) => Some(own),
            _ => None,
        }
    }
    /// The picture that tells which area is where.
    pub fn map(&mut self, key: &str) -> Answer<Option<Image>> {
        let world = self.world.clone();
        let Some(Object::Areas(own)) = world.object(key) else { return Ok(None) };
        match own.map.as_ref() {
            Some(refer) => self.files.image(&world.key(refer)),
            None => Ok(None),
        }
    }
    fn flags_of(&self, key: &str) -> Vec<u8> {
        if let Some(own) = self.flags.get(key) {
            return own.clone();
        }
        let all = self.areas(key).map_or(&[][..], |own| &own.areas);
        all.iter().map(|area| self.area(area).map_or(0, |own| own.flags)).collect()
    }
    /// Changes the flags of the areas with a number, or of all.
    pub fn mark(&mut self, key: &str, id: Option<i32>, set: u8, clear: u8) {
        let mut flags = self.flags_of(key);
        for (i, own) in flags.iter_mut().enumerate() {
            let found = id.is_none_or(|id| {
                self.areas(key).and_then(|all| self.area(all.areas.get(i)?)).is_some_and(|area| area.id == id)
            });
            if found {
                *own = *own & !clear | set;
            }
        }
        self.flags.insert(key.to_owned(), flags);
        let boards: Vec<usize> = self.picks.iter().filter(|(_, pick)| pick.areas == key).map(|(i, _)| *i).collect();
        for board in boards {
            // The looks are drawn again when it is asked for a choice.
            self.stage.boards[board].over.clear();
        }
    }
    /// Lays the looks of the areas over a box.
    pub fn look(&mut self, h: &mut dyn HostServices, board: usize) -> Answer {
        let Some(pick) = self.picks.get(&board).cloned() else { return Ok(()) };
        let world = self.world.clone();
        let Some(Object::Areas(all)) = world.object(&pick.areas) else { return Ok(()) };
        let flags = self.flags_of(&pick.areas);
        let mut out = vec![];
        for (i, flags) in flags.into_iter().enumerate() {
            let Some(own) = all.areas.get(i).and_then(|pointer| self.area(pointer)).cloned() else { continue };
            if own.id == 0 {
                continue;
            }
            let mut images = [None, None, None, None];
            for (image, look) in images.iter_mut().zip(&own.looks) {
                if let Some(refer) = look {
                    *image = self.files.image(&world.key(refer))?;
                }
            }
            let [on, off, over, down] = images;
            let art = |image: &Image, by: i32| Art::picture(&image.picture, [image.at[0] + by, image.at[1] + by]);
            let enabled = flags & ENABLED != 0;
            if enabled {
                out.extend(on.iter().map(|image| art(image, 0)));
            } else if let Some(image) = off.as_ref().filter(|_| flags & IGNORED == 0) {
                out.push(art(image, 0));
                continue;
            } else if flags & DARK != 0
                && let Some(map) = self.map(&pick.areas)?
            {
                let mask = self.make(h, &format!("@area:{}:{i}:0:255", pick.areas))?;
                out.push(Art::picture(&mask, map.at));
            }
            if pick.pressed == Some(i) {
                if let Some(image) = &down {
                    out.push(art(image, 0));
                    continue;
                }
                if let Some(image) = over.as_ref().or(on.as_ref()) {
                    out.push(art(image, 2));
                    continue;
                }
            }
            if pick.hover == Some(i) && enabled {
                if let Some(image) = &over {
                    out.push(art(image, 0));
                } else if let Some(map) = self.map(&pick.areas)? {
                    let mask = self.make(h, &format!("@area:{}:{i}:255:128", pick.areas))?;
                    out.push(Art::picture(&mask, map.at));
                }
            }
        }
        self.stage.boards[board].over = out;
        Ok(())
    }
    /// Follows the pointer over the areas of a box. Gives the number of the
    /// one that was chosen.
    pub fn pick(&mut self, h: &mut dyn HostServices, board: usize) -> Answer<Option<i32>> {
        let Some(old) = self.picks.get(&board).cloned() else { return Ok(None) };
        let own = &self.stage.boards[board];
        let place = [own.place[0] + own.body[0], own.place[1] + own.body[1]];
        let at = [self.input.at[0] - place[0], self.input.at[1] - place[1]];
        let map = self.map(&old.areas)?;
        let under = map.and_then(|map| {
            let [x, y] = [at[0] - map.at[0], at[1] - map.at[1]];
            let [w, h] = map.picture.size;
            ((0..w).contains(&x) && (0..h).contains(&y)).then(|| map.picture.pixels[((y * w + x) * 4) as usize] as usize)
        });
        let world = self.world.clone();
        let id = |i: usize| -> i32 {
            let Some(Object::Areas(all)) = world.object(&old.areas) else { return -1 };
            match all.areas.get(i).and_then(|pointer| world.at(pointer)) {
                Some(Object::Area(own)) => own.id,
                _ => -1,
            }
        };
        let open = |i: &usize| self.flags_of(&old.areas).get(*i).is_some_and(|flags| flags & ENABLED != 0) && id(*i) > 0;
        let mut new = old.clone();
        if under.is_some() {
            new.hover = under;
        }
        if self.input.press {
            new.pressed = under.filter(open);
        }
        let mut chosen = None;
        if self.input.release || self.input.press && self.input.release {
            chosen = new.pressed.take().filter(|own| under == Some(*own)).map(id);
        }
        if new != old || self.stage.boards[board].over.is_empty() {
            self.picks.insert(board, new);
            if let Err(halt) = self.look(h, board) {
                self.picks.insert(board, old);
                return Err(halt);
            }
            self.stage.refresh(board);
        }
        if chosen.is_some() {
            (self.input.press, self.input.release) = (false, false);
        }
        Ok(chosen)
    }
}
