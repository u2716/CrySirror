// SPDX-License-Identifier: MPL-2.0
//! Save files, their small pictures, and the buttons that show them.
use super::{
    block::{Block, TEXT_SIZE, at, opt},
    object::{Button, Object},
    scene::Look,
    text::{self, Area},
    world::{World, task},
};
use crate::files::{Answer, Halt};
use anyhow::Result;
use crysirror_core::service::CivilTime;
use crysirror_image::decode_standard;

/// A `SYSTEMTIME` some time after a clock was read.
pub(crate) fn stamp(civil: &CivilTime, later: u64) -> [u8; 16] {
    let time = CivilTime::from_unix_ms(civil.client, civil.unix_ms + later as i64, civil.utc_offset_seconds);
    let Some(t) = time else { return [0; 16] };
    let day = crysirror_core::service::civil_weekday(t.year, t.month, t.day).unwrap_or(0);
    let parts = [
        t.year as u16,
        t.month.into(),
        day.into(),
        t.day.into(),
        t.hour.into(),
        t.minute.into(),
        t.second.into(),
        t.millisecond,
    ];
    let mut out = [0; 16];
    out.chunks_exact_mut(2).zip(parts).for_each(|(to, part)| to.copy_from_slice(&part.to_le_bytes()));
    out
}

/// Where the parts of a slot's button stand.
#[derive(Clone, Default)]
pub(crate) struct Form {
    /// Place, letter size and frame of the date.
    pub note: ([i32; 2], i32, String),
    pub comment: Option<Area>,
    pub picture: [i32; 4],
}

#[derive(Clone, Default)]
pub(crate) struct Slots {
    pub mode: i32,
    pub colours: [i32; 2],
    /// The usual slots and the extra ones.
    pub forms: [Form; 2],
    pub new: ([i32; 2], String),
}

/// The name of a slot's files without their extension.
fn name(world: &World, page: i32, slot: i32) -> String {
    format!("{}/sav_{page:02}{slot:02}", world.folder)
}

impl World {
    pub fn position(&self) -> [i32; 2] {
        self.options.ints(opt::PAGE)
    }
    pub fn slot(&self, page: i32, slot: i32) -> Option<Result<Block>> {
        let bytes = self.store.get(&format!("{}.sav", name(self, page, slot)))?;
        Some(Block::read(bytes, at::MAGIC, at::SIZE))
    }
    pub fn slot_exists(&self, page: i32, slot: i32) -> bool {
        self.store.get(&format!("{}.sav", name(self, page, slot))).is_some()
    }
    /// Writes the state of the last way back, and has its picture made.
    pub fn save(&mut self) {
        let [page, slot] = self.position();
        let time = self.stamp();
        self.kept.set_ints(at::TIME, &time.as_chunks().0.iter().map(|b| i32::from_le_bytes(*b)).collect::<Vec<_>>());
        // The words are those that stand on the screen, not those of the way back.
        let words = self.story.text(at::MESSAGE, TEXT_SIZE);
        self.kept.set_text(at::MESSAGE, TEXT_SIZE, &words);
        let name = name(self, page, slot);
        self.store.put(&format!("{name}.sav"), self.kept.write(at::MAGIC));
        if let Some(shot) = self.shot.clone() {
            let name = format!("{name}.bmp");
            self.capturing.insert(name.clone());
            self.captures.push_back((name, shot, self.gallery.thumbnail));
        }
        self.save_options();
    }

    /// The button of a slot: its frame with the date, the words last read
    /// and the small picture on it.
    pub fn slot_button(&mut self, vm: u32, task: u32, [page, slot]: [i32; 2], image: &str, extra: bool) -> Answer<Option<u32>> {
        let file = name(self, page, slot);
        if self.capturing.contains(&format!("{file}.bmp")) {
            return Err(Halt::Wait);
        }
        let Some((mut button, _)) = Button::load(self, image, false)? else { return Ok(None) };
        let slots = self.slots.clone();
        let latest = self.position() == [page, slot] && !slots.new.1.is_empty();
        let new = if latest { self.picture(&slots.new.1)? } else { None };
        let form = &slots.forms[usize::from(extra)];
        let found = match self.slot(page, slot) {
            Some(Ok(block)) => Some(block),
            Some(Err(error)) => {
                log::warn!("AZ System: {file}: {error:#}");
                None
            }
            None => None,
        };
        let date = found.as_ref().map_or("----/--/-- --:--:--".to_owned(), date);
        let mut over = Look::default();
        if found.is_some() {
            if let Some(new) = &new {
                over.blit(slots.new.0, new);
            }
            let picture = self.store.get(&format!("{file}.bmp")).cloned();
            if let Some(picture) = picture.and_then(|bytes| decode_standard(&bytes).ok()) {
                let size = [picture.width as i32, picture.height as i32];
                let upload = self.upload(size, picture.rgba.to_vec());
                over.blit([form.picture[0], form.picture[1]], &Look::upload(&upload));
            }
        }
        for state in 0..5 {
            let colour = slots.colours[usize::from(matches!(state, 1..=3))];
            let Some(look) = &mut button.images[state] else { continue };
            let (note, size, frame) = &form.note;
            if !frame.is_empty() {
                let area = Area { at: *note, columns: 256, rows: 1, size: *size, pitch: 0, ruby: 0 };
                let marks = text::plain(area, &frame.replacen("%s", &date, 1));
                let art = text::draw(&self.pen, &marks, look.size, [colour, 0], text::mode(slots.mode));
                look.blit([0; 2], &Look { size: look.size, art, ..Look::default() });
            }
            if let (Some(block), Some(area)) = (&found, form.comment) {
                let marks = text::place(area, &block.text(at::MESSAGE, TEXT_SIZE), false);
                let art = text::draw(&self.pen, &marks, look.size, [colour, 0], text::mode(slots.mode));
                look.blit([0; 2], &Look { size: look.size, art, ..Look::default() });
            }
            look.blit([0; 2], &over);
        }
        let on = found.is_some() || self.front() == task::SAVE;
        let look = button.images[0].clone().unwrap_or_default();
        // Scripts enable the button by this number before they give it their own.
        button.tag = i32::from(on);
        let id = self.object(vm, Some((task, look)), Object::Button(button));
        self.enable(id, on);
        Ok(Some(id))
    }
}

fn date(block: &Block) -> String {
    let half = |n: usize| i32::from(u16::from_le_bytes([block.byte(2 * n), block.byte(2 * n + 1)]));
    format!("{:04}/{:02}/{:02} {:02}:{:02}:{:02}", half(0), half(1), half(3), half(4), half(5), half(6))
}
