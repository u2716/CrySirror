// SPDX-License-Identifier: MPL-2.0
//! The last 256 lines of the story, and the sheet they are read on.
use super::{
    object::{Button, Object, Slider},
    scene::Look,
    sound::{SYSTEM, Tune, VOICE},
    text::{self, wide},
    world::{World, event},
};
use crate::files::Answer;
use crysirror_core::service::buttons as b;
use std::collections::VecDeque;

const COLUMNS: i32 = LINE[0];
const ROWS: i32 = LINE[1];
/// Half-width cells of a line and lines of the sheet.
const LINE: [i32; 2] = [60, 20];
const KEPT: usize = 256;

#[derive(Clone, Default)]
pub(crate) struct Line {
    text: String,
    pub voices: Vec<(i32, String)>,
    /// Its voices follow each other instead of sounding together.
    in_turn: bool,
}

#[derive(Default)]
pub(crate) struct Log {
    lines: VecDeque<Line>,
    /// Lines that were dropped at the top.
    lost: i32,
    column: i32,
    name: String,
    quoted: bool,
}

impl Log {
    fn line(&mut self) -> &mut Line {
        if self.lines.is_empty() {
            self.lines.push_back(Line::default());
        }
        self.lines.back_mut().expect("a line was just added")
    }
    fn feed(&mut self) {
        self.lines.push_back(Line::default());
        if self.lines.len() > KEPT {
            self.lines.pop_front();
            self.lost += 1;
        }
    }
    /// Ends what one person says.
    pub fn close(&mut self) {
        if self.column > 0 {
            self.name.clear();
            (self.quoted, self.column) = (false, 0);
            self.feed();
        }
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn add(&mut self, name: &str, words: &str, voices: Vec<(i32, String)>, in_turn: bool) {
        if !name.is_empty() && name != self.name {
            self.close();
            let line = self.line();
            (line.text, line.voices, line.in_turn) = (name.to_owned(), voices, in_turn);
            self.column = text::cells(name);
            self.close();
            self.name = name.to_owned();
        } else if !voices.is_empty() {
            self.close();
            let line = self.line();
            (line.voices, line.in_turn) = (voices, in_turn);
        }
        self.write(words);
    }
    fn write(&mut self, words: &str) {
        let words: Vec<char> = words.chars().collect();
        if self.column == 0 && !self.quoted {
            self.quoted = matches!(words.first(), Some('「' | '（' | '『'));
        }
        let (mut i, mut indent) = (0, false);
        while i < words.len() {
            let rest = &words[i..];
            let mut c = rest[0];
            let mut taken = 1;
            if c == '\\' && rest.len() > 1 {
                (c, taken) = (rest[1], 2);
                if c == 'n' {
                    i += taken;
                    self.feed();
                    (self.column, indent) = (0, true);
                    continue;
                }
            } else if c == '<'
                && let Some(end) = rest.iter().position(|c| *c == '>')
            {
                i += end + 1;
                continue;
            } else if c == '['
                && let Some(end) = rest.iter().position(|c| *c == ']')
            {
                let body: String = rest[1..end].iter().collect();
                let (base, reading) = body.split_once(':').unwrap_or((&body, ""));
                let both = format!("{base}({reading})");
                let size = text::cells(&both);
                if self.column + size > COLUMNS {
                    self.feed();
                    self.column = 0;
                    self.indent(true);
                }
                self.line().text += &both;
                self.column += size;
                i += end + 1;
                continue;
            }
            let end = self.column + 1 + i32::from(wide(c));
            let next = rest.get(taken).copied();
            if end > COLUMNS || end == COLUMNS && (!text::closer(c) || next.is_some_and(text::closer)) {
                self.feed();
                (self.column, indent) = (0, true);
                continue;
            }
            if indent && self.column == 0 && !matches!(c, '\u{3000}' | ' ') {
                self.indent(true);
            }
            self.line().text.push(c);
            self.column += 1 + i32::from(wide(c));
            i += taken;
        }
    }
    fn indent(&mut self, on: bool) {
        if on && self.quoted {
            self.line().text.push('\u{3000}');
            self.column = 2;
        }
    }
    fn total(&self) -> i32 {
        self.lost + self.lines.len() as i32 - i32::from(self.column == 0 && !self.lines.is_empty())
    }
    fn get(&self, n: i32) -> Option<&Line> {
        self.lines.get(usize::try_from(n - self.lost).ok()?)
    }
}

/// How the script of the sheet wants it.
#[derive(Default)]
pub(crate) struct View {
    pub task: u32,
    pub at: [i32; 2],
    pub size: i32,
    pub pitch: i32,
    /// Lines of a slow, a fast and a wheel step.
    pub steps: [i32; 3],
    pub button: (String, i32),
    pub slider: (String, [i32; 2], i32),
    scroll: i32,
    sheet: Option<u32>,
    knob: Option<u32>,
    buttons: Vec<(u32, i32)>,
    waiting: VecDeque<(i32, String)>,
}

const SHEET: i32 = 851_968;
const GROUND: i32 = 921_600;
const FRONT: i32 = 196_608;

impl World {
    /// Makes the sheet over the picture of the story.
    pub fn open_log(&mut self) -> Answer {
        let Some(view) = &self.view else { return Ok(()) };
        let (task, name, voice) = (view.task, view.slider.clone(), view.button.0.clone());
        let knob = Slider::load(self, &name.0, name.2, self.log_steps(), true)?;
        Button::load(self, &voice, false)?;
        if let Some(shot) = self.shot.clone() {
            self.put(task, Look::scene(&shot, self.size), [0; 2], GROUND);
        }
        let sheet = self.put(task, Look::default(), view_at(self), SHEET);
        let scroll = (self.log.total() - ROWS).max(self.log.lost.min(self.log.total()));
        let mut made = None;
        if let Some((mut slider, look)) = knob {
            slider.set(scroll - self.log.lost);
            let id = self.object(task, Some((task, look)), Object::Slider(slider));
            self.show_object(id, name.1, FRONT);
            made = Some(id);
        }
        if let Some(view) = &mut self.view {
            (view.scroll, view.sheet, view.knob) = (scroll, Some(sheet), made);
        }
        self.draw_log()
    }
    fn log_steps(&self) -> i32 {
        (self.log.total() - self.log.lost - ROWS + 1).max(1)
    }
    pub fn draw_log(&mut self) -> Answer {
        let Some(view) = &self.view else { return Ok(()) };
        let (Some(sheet), task, name) = (view.sheet, view.task, view.button.0.clone()) else { return Ok(()) };
        let (at, offset, size, step) = (view.at, view.button.1, view.size, view.size + view.pitch);
        let (from, old) = (view.scroll.max(0), view.buttons.clone());
        let extent = [size * (COLUMNS + 3) / 2 + offset, step * ROWS];
        let voice = Button::load(self, &name, false)?;
        old.into_iter().for_each(|(id, _)| self.release(id));
        let mut look = Look { size: extent, ..Look::default() };
        let mut buttons = vec![];
        for row in 0..ROWS {
            let Some(line) = self.log.get(from + row) else { break };
            let area = text::Area { at: [offset, row * step], columns: 256, rows: 1, size, pitch: 0, ruby: 0 };
            let marks = text::plain(area, &line.text);
            look.art.extend(text::draw(&self.pen, &marks, extent, [0xff_ffff, 0], text::mode(1)));
            if line.voices.is_empty() {
                continue;
            }
            if let Some((button, look)) = voice.clone() {
                let id = self.object(task, Some((task, look)), Object::Button(button));
                self.show_object(id, [at[0], at[1] + row * step], FRONT);
                buttons.push((id, from + row));
            }
        }
        if let Some(node) = self.stage.nodes.get_mut(&sheet) {
            node.look = look;
        }
        if let Some(view) = &mut self.view {
            view.buttons = buttons;
        }
        Ok(())
    }
    pub fn scroll_log(&mut self, lines: i32) -> Answer {
        let Some(view) = &self.view else { return Ok(()) };
        let least = self.log.lost;
        let to = (view.scroll + lines).min(self.log.total() - ROWS).max(least);
        self.scroll_to(to)
    }
    fn scroll_to(&mut self, to: i32) -> Answer {
        let least = self.log.lost;
        let Some(view) = self.view.as_mut().filter(|view| view.scroll != to) else { return Ok(()) };
        view.scroll = to;
        let knob = view.knob;
        if let Some(Object::Slider(slider)) = knob.and_then(|id| self.objects.get_mut(&id)) {
            slider.set(to - least);
        }
        if let Some(id) = knob {
            self.place_slider(id);
        }
        self.draw_log()
    }
    /// What the pointer does to the sheet's own buttons. False for others.
    pub fn hear_log(&mut self, id: u32, kind: i32, value: i32) -> Answer<bool> {
        let Some(view) = &self.view else { return Ok(false) };
        if view.knob == Some(id) {
            if kind == event::SCROLL {
                self.scroll_to(self.log.lost + value)?;
            }
            return Ok(true);
        }
        let Some(line) = view.buttons.iter().find(|(own, _)| *own == id).map(|(_, line)| *line) else {
            return Ok(false);
        };
        if kind == event::CLICK
            && let Some(line) = self.log.get(line).cloned()
        {
            self.sounds.stop_range(VOICE..SYSTEM + 1, 0, true);
            if line.in_turn {
                if let Some(view) = &mut self.view {
                    view.waiting = line.voices.into();
                }
            } else {
                for (person, name) in &line.voices {
                    self.log_voice(VOICE + *person as usize % 32, *person, name);
                }
            }
        }
        Ok(true)
    }
    fn log_voice(&mut self, channel: usize, person: i32, name: &str) {
        let tune = Tune { name, looping: false, volume: 100, fade: 0, free: true };
        self.sounds.play_as(&self.options, channel, VOICE + person as usize % 32, tune);
    }
    /// Keys and wheel of the sheet, and voices that follow each other.
    pub fn tick_log(&mut self) -> Answer {
        const LAST: usize = SYSTEM - 1;
        let Some(view) = &mut self.view else { return Ok(()) };
        if !view.waiting.is_empty()
            && !self.sounds.playing(LAST)
            && let Some((person, name)) = view.waiting.pop_front()
        {
            self.log_voice(LAST, person, &name);
        }
        let Some(view) = &self.view else { return Ok(()) };
        let step = view.steps[2];
        if self.input.up(b::MOUSE_RIGHT) {
            self.requests.push_back(super::world::Request::Pop);
        }
        let mut lines = -step * self.input.wheel();
        for (key, count) in [(b::UP, -1), (b::DOWN, 1), (b::PAGE_UP, -ROWS / 2), (b::PAGE_DOWN, ROWS / 2)] {
            if self.input.up(key) {
                lines += count;
            }
        }
        if lines == 0 { Ok(()) } else { self.scroll_log(lines) }
    }
}

fn view_at(world: &World) -> [i32; 2] {
    world.view.as_ref().map_or([0; 2], |view| view.at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_stands_once_over_what_is_said() {
        let mut log = Log::default();
        log.add("【橘華】", "「あ\\nい」", vec![(2, "kkk_0001".into())], true);
        log.close();
        log.add("", "う", vec![], false);
        let lines: Vec<&str> = log.lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(lines, ["【橘華】", "「あ", "\u{3000}い」", "う"]);
        assert_eq!((log.lines[0].voices.len(), log.total()), (1, 4));
    }
}
