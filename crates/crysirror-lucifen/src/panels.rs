// SPDX-License-Identifier: MPL-2.0
//! Widgets that show text: message windows, choices, lists and entries.
use crate::{
    font::Font,
    input::Input,
    layers::{Body, Layer},
    memory::decode,
    player::{Answer, Args, Player, given, unhandled},
    surface::{Kernel, Place, Rect, Surface},
    text::{Item, wide},
    widgets::{Args2, Look, Sort, Widget},
};
use anyhow::{Context, Result};
use crysirror_core::service::{FontLibrary, HostServices, TextInputSessionHandle, TextInputSessionSpec};
use std::sync::Arc;

const COPY: Kernel = Kernel::Mode { mode: 0, opacity: 255, hold_alpha: false };
const OVER: Kernel = Kernel::Mode { mode: 3, opacity: 255, hold_alpha: false };

/// Pictures of a frame: its look, its shape, and its shape without a look.
type Frame = [Option<Arc<Surface>>; 3];

/// How a window looks behind its text.
#[derive(Clone, Debug)]
pub(crate) struct Ground {
    framed: bool,
    colour: i32,
    opacity: u8,
}
impl Ground {
    /// The picture behind the text, unless there is none.
    fn compose(&self, [look, shape, bare]: &Frame) -> Option<Surface> {
        let mask = if self.framed { shape } else { bare };
        let size = [shape, bare, look].into_iter().flatten().next().map(|s| [s.width, s.height])?;
        let Some(mask) = mask else { return look.as_deref().cloned() };
        let mut out = Surface::new(size[0], size[1], 32)?;
        let [r, g, b, _] = crate::surface::rgba(self.colour);
        for y in 0..size[1].min(mask.height) {
            for x in 0..size[0].min(mask.width) {
                let level = crate::surface::scale(mask.sample(x, y).byte, self.opacity);
                out.put(x, y, [r, g, b, level]);
            }
        }
        if self.framed && let Some(look) = look {
            out.draw(look, Place::default(), OVER);
        }
        out.alpha = true;
        Some(out)
    }
    fn plain(&self) -> i32 {
        if self.opacity == 0 { 0 } else { self.colour & 0xFF_FFFF | i32::from(self.opacity) << 24 }
    }
}

/// Text that is written line by line.
#[derive(Clone, Debug)]
pub(crate) struct Window {
    font: i32,
    /// Left, top, right, bottom.
    margin: [i32; 4],
    pad: [i32; 4],
    ground: Ground,
    frame: Frame,
    /// Frame and colour together.
    back: Option<Surface>,
    /// Wide characters sit in the middle of their cell.
    centred: bool,
    wrap: bool,
    /// Lines run down, the first one on the right.
    down: bool,
    letter: i32,
    line: i32,
    hanging: i32,
    ruby: i32,
    least: i32,
    pen: [i32; 2],
    indent: i32,
    /// Added to the height of the font.
    grown: i32,
    last: Vec<u8>,
    message: Option<Box<Message>>,
}

/// What makes a window tell the message of the script.
#[derive(Clone, Debug, Default)]
pub(crate) struct Message {
    /// 1 writes, 2 waits at a mark, 3 is at the end, 4 was cut short.
    state: u8,
    running: bool,
    cut: bool,
    next: u64,
    clicks: bool,
    /// The window for the speaker, and where the name stands in it.
    name: i32,
    named: bool,
    place: u8,
    second: Vec<u8>,
    /// While this box is checked, texts pass at once.
    check: i32,
    strip: i32,
    playing: i32,
}

#[derive(Clone, Debug)]
struct Option_ {
    text: Vec<u8>,
    disabled: bool,
    layer: i32,
    surface: i32,
    state: u8,
}

#[derive(Clone, Debug)]
pub(crate) struct Choice {
    font: i32,
    size: [i32; 2],
    gap: i32,
    margin: [i32; 4],
    pad: [i32; 2],
    ground: Ground,
    frames: [Frame; 3],
    cells: i32,
    pressed: bool,
    disabled: bool,
    /// Not read, read, pointed at, disabled.
    colours: [i32; 4],
    ramps: [[i32; 2]; 4],
    highlight: (u8, i32),
    shift: [i32; 2],
    items: Vec<Option_>,
    /// Layer and bitmap above and below the items.
    ends: [Option<(i32, i32)>; 2],
    pointed: Option<usize>,
    chosen: i32,
    until: u64,
    /// The present question of the script colours what was read.
    marks: bool,
    held: bool,
    /// The height the items stand around, and where the first one is.
    stand: Option<[i32; 2]>,
}

#[derive(Clone, Debug)]
pub(crate) struct List {
    font: i32,
    slider: i32,
    length: i32,
    gap: i32,
    check: Option<Arc<Surface>>,
    back: i32,
    line: i32,
    select: i32,
    rows: Vec<Row>,
    /// Rows are named by their font.
    faces: bool,
    value: i32,
    pointed: i32,
    scroll: i32,
}
#[derive(Clone, Debug)]
struct Row {
    text: Vec<u8>,
    face: Option<String>,
    on: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    font: i32,
    text: Vec<u8>,
    limit: usize,
    lines: i32,
    columns: i32,
    gap: i32,
    pad: i32,
    frame: bool,
    cursor: usize,
    colour: i32,
    held: bool,
    /// Memory the script reads the text from.
    memory: u32,
    since: u64,
    lit: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum Panel {
    Text(Window),
    Choice(Choice),
    List(List),
    Entry(Entry),
    /// Lent out while it is changed.
    Away,
}

/// Colours of lists and entries made from now on.
#[derive(Clone, Debug)]
pub(crate) struct Paint {
    cursor: i32,
    list: [i32; 3],
    session: Option<TextInputSessionHandle>,
    area: [i32; 4],
}
impl Default for Paint {
    fn default() -> Self {
        Self { cursor: 0, list: [-0x3F3F_3F40, -25409, -1_073_009_705], session: None, area: [0, 0, 1, 1] }
    }
}

/// Characters that may not end or begin a line.
const LAST: &str = "‘“（〔［｛〈《「『【￥＄￡\\$([{｢";
const FIRST: &str = "。，、．：；゛゜ヽヾゝゞ々’”）〕］｝〉》」』】°′″℃￠％‰%),:;]}｡｣ﾞﾟ";
/// They may hang only after another one of them.
const SMALL: &str = "・？！ーぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮヵヶ!.?､･ｧｨｩｪｫｬｭｮｯｰ";

fn among(list: &str, c: &[u8]) -> bool {
    let c = decode(c);
    !c.is_empty() && list.contains(&*c)
}

impl Window {
    fn new(font: i32) -> Self {
        Self {
            font,
            margin: [8; 4],
            pad: [2; 4],
            ground: Ground { framed: true, colour: 0, opacity: 0x80 },
            frame: Frame::default(),
            back: None,
            centred: false,
            wrap: true,
            down: false,
            letter: 0,
            line: 0,
            hanging: 2,
            ruby: -2,
            least: 0,
            pen: [8; 2],
            indent: 0,
            grown: 0,
            last: vec![],
            message: None,
        }
    }
    fn clear(&mut self, to: &mut Surface) {
        match &self.back {
            Some(back) => {
                to.draw(back, Place::default(), COPY);
                if !back.alpha {
                    to.fill_alpha(255, None);
                }
            }
            None => {
                to.fill(self.ground.plain(), None);
            }
        }
        to.alpha = true;
        self.home(to.width);
    }
    fn home(&mut self, width: i32) {
        self.pen = [if self.down { width - self.margin[2] + 1 } else { self.margin[0] }, self.margin[1]];
        self.indent = 0;
        self.last.clear();
    }
    /// Goes to the next line; false when the page is full.
    fn turn(&mut self, tall: i32, height: i32) -> bool {
        let step = tall + self.pad[1] + self.pad[3];
        if self.down {
            let x = self.pen[0] - self.line - step;
            if x - tall <= self.margin[0] {
                return false;
            }
            self.pen = [x, self.margin[1] + self.indent];
            return true;
        }
        if step + self.line + tall + self.pen[1] > height - self.margin[3] {
            return false;
        }
        self.pen = [self.margin[0] + self.indent, self.pen[1] + self.line + step];
        true
    }
    /// Makes room for something as wide as a character.
    fn room(&mut self, c: &[u8], tall: i32, high: i32, size: [i32; 2]) -> bool {
        let (at, end) = if self.down { (self.pen[1], size[1] - self.margin[3]) } else { (self.pen[0], size[0] - self.margin[2]) };
        if !self.wrap || at <= end - high * self.hanging {
            return true;
        }
        let keep = among(LAST, &self.last) || among(FIRST, c) || among(SMALL, &self.last) && among(SMALL, c);
        keep && high + at <= end || self.turn(tall, size[1])
    }
}

impl Choice {
    fn cell(&self, item: &Option_) -> i32 {
        match item.state {
            0 | 1 => item.state.into(),
            2 if self.pressed => 2,
            2 => 1,
            _ if self.disabled => 2 + i32::from(self.pressed),
            _ => 0,
        }
    }
    fn count(&self) -> i32 {
        2 + i32::from(self.pressed) + i32::from(self.disabled)
    }
}

impl Panel {
    /// Layers besides the one of the widget.
    pub fn layers(&self) -> Vec<i32> {
        match self {
            Self::Choice(c) => {
                let ends = c.ends.iter().flatten().map(|(layer, _)| *layer);
                c.items.iter().map(|item| item.layer).chain(ends).collect()
            }
            _ => vec![],
        }
    }
    pub fn surfaces(&self) -> Vec<i32> {
        match self {
            Self::Choice(c) => {
                let ends = c.ends.iter().flatten().map(|(_, surface)| *surface);
                c.items.iter().map(|item| item.surface).chain(ends).collect()
            }
            _ => vec![],
        }
    }
    /// Widgets that belong to it.
    pub fn owns(&self) -> Option<i32> {
        match self {
            Self::List(list) => Some(list.slider),
            _ => None,
        }
    }
    /// Widgets that move with it, and whether they show when it does.
    pub fn follows(&self) -> Option<(i32, bool)> {
        match self {
            Self::List(list) => Some((list.slider, true)),
            Self::Text(Window { message: Some(message), .. }) if message.name != 0 => {
                Some((message.name, message.named))
            }
            _ => None,
        }
    }
    pub fn hits(&self, widget: &Widget, [x, y]: [i32; 2]) -> bool {
        match self {
            Self::Text(_) | Self::Away => false,
            Self::Choice(c) if c.held => false,
            _ => {
                let [w, h] = widget.cell;
                Rect::new(widget.at[0], widget.at[1], widget.at[0] + w, widget.at[1] + h).holds(x, y)
            }
        }
    }
    pub fn part(&self, widget: &Widget, n: i32, surface: bool) -> i32 {
        let pick = |(layer, bitmap): (i32, i32)| if surface { bitmap } else { layer };
        match self {
            Self::Choice(c) => match usize::try_from(n) {
                Err(_) => c.ends[0].map_or(0, pick),
                Ok(n) => match c.items.get(n) {
                    Some(item) => pick((item.layer, item.surface)),
                    None => c.ends[1].map_or(0, pick),
                },
            },
            _ => pick((widget.layer, widget.surface)),
        }
    }
    pub fn value(&self) -> i32 {
        match self {
            Self::Choice(c) => c.items.len() as i32,
            Self::List(list) => list.value,
            Self::Entry(entry) => entry.memory as i32,
            _ => -1,
        }
    }
}

impl Player {
    fn sketch(&self, font: i32) -> Result<Font> {
        let id = if font == 0 { self.fonts.usual } else { font };
        self.fonts.list.get(&id).cloned().with_context(|| format!("no font {font:#x}"))
    }
    fn letters(&self) -> Result<Arc<dyn FontLibrary>> {
        self.library.clone().context("no font library")
    }
    fn ink(&mut self, to: &mut Surface, at: [i32; 2], text: &[u8], font: &Font) -> Result<[i32; 2]> {
        let library = self.letters()?;
        font.draw(library.as_ref(), &mut self.fonts.glyphs, to, at, &decode(text), true)
    }
    fn broad(&self, text: &[u8], font: &Font) -> Result<[i32; 2]> {
        Ok(font.measure(self.letters()?.as_ref(), &decode(text))?.size)
    }

    fn take_panel(&mut self, id: i32) -> Option<Panel> {
        match &mut self.widgets.list.get_mut(&id)?.sort {
            Sort::Other(panel) => Some(std::mem::replace(panel, Panel::Away)),
            _ => None,
        }
    }
    fn give_panel(&mut self, id: i32, panel: Panel) {
        if let Some(Sort::Other(place)) = self.widgets.list.get_mut(&id).map(|w| &mut w.sort) {
            **place = panel;
        }
    }
    fn window(&mut self, id: i32) -> Option<&mut Window> {
        match &mut self.widgets.list.get_mut(&id)?.sort {
            Sort::Other(panel) => match &mut **panel {
                Panel::Text(window) => Some(window),
                _ => None,
            },
            _ => None,
        }
    }
    fn message(&mut self, id: i32) -> Option<&mut Message> {
        self.window(id)?.message.as_deref_mut()
    }
    fn choice(&mut self, id: i32) -> Option<&mut Choice> {
        match &mut self.widgets.list.get_mut(&id)?.sort {
            Sort::Other(panel) => match &mut **panel {
                Panel::Choice(choice) => Some(choice),
                _ => None,
            },
            _ => None,
        }
    }
    fn rows(&mut self, id: i32) -> Option<&mut List> {
        match &mut self.widgets.list.get_mut(&id)?.sort {
            Sort::Other(panel) => match &mut **panel {
                Panel::List(list) => Some(list),
                _ => None,
            },
            _ => None,
        }
    }
    fn entry(&mut self, id: i32) -> Option<&mut Entry> {
        match &mut self.widgets.list.get_mut(&id)?.sort {
            Sort::Other(panel) => match &mut **panel {
                Panel::Entry(entry) => Some(entry),
                _ => None,
            },
            _ => None,
        }
    }
    /// Lends a window and its bitmap for drawing.
    fn write_in<T>(&mut self, id: i32, act: impl FnOnce(&mut Self, &mut Window, &mut Surface) -> Result<T>) -> Result<Option<T>> {
        let Some(surface) = self.widgets.list.get(&id).map(|w| w.surface) else { return Ok(None) };
        if self.window(id).is_none() {
            return Ok(None);
        }
        let Some(mut bitmap) = self.stage.surfaces.remove(&surface) else { return Ok(None) };
        let Some(Panel::Text(mut window)) = self.take_panel(id) else { return Ok(None) };
        let done = act(self, &mut window, &mut bitmap);
        bitmap.version += 1;
        self.stage.surfaces.insert(surface, bitmap);
        self.give_panel(id, Panel::Text(window));
        done.map(Some)
    }
    /// Keeps a problem of a step nobody asked for; the player stops with it.
    fn note(&mut self, done: Result<()>) {
        if let Err(error) = done {
            self.problem.get_or_insert(error);
        }
    }
    fn tall(&self, window: &Window) -> Result<(Font, i32)> {
        let mut font = self.sketch(window.font)?;
        let tall = window.least.max(font.height);
        font.height = (font.height + window.grown).clamp(1, 400);
        if window.down {
            font.face.insert(0, '@');
            font.angle = 2700;
        }
        Ok((font, tall))
    }

    /// Reads the pictures of a frame: look, shape, bare shape.
    fn frame(&mut self, names: [i32; 3]) -> Answer<Frame> {
        let mut frame = Frame::default();
        for (n, name) in names.into_iter().enumerate() {
            let name = self.optional(name)?;
            if !name.is_empty() {
                frame[n] = self.files.picture(&name, if n == 0 { 32 } else { 8 })?;
            }
        }
        Ok(frame)
    }
    fn add_panel(&mut self, panel: Panel, at: [i32; 2], surface: Option<Surface>, look: &Look) -> i32 {
        let id = self.add_widget(Sort::Other(Box::new(panel)), at, look);
        if let Some(mut surface) = surface {
            surface.alpha = true;
            let cell = [surface.width, surface.height];
            let surface = self.add_surface(surface);
            self.stage.tags.remove(&surface);
            let layer = self.widget_layer(surface, cell, at, look);
            if let Some(widget) = self.widgets.list.get_mut(&id) {
                (widget.layer, widget.surface, widget.cell) = (layer, surface, cell);
            }
        }
        id
    }

    /// `[x, y, width, height, font, ?, look, shape, bare shape, priority]`
    fn add_window(&mut self, a: &Args, message: bool) -> Answer {
        let plain = a[5] == -1;
        let frame = if plain { Frame::default() } else { self.frame([a[6], a[7], a[8]])? };
        let mut window = Window::new(a[4]);
        window.back = window.ground.compose(&frame);
        window.frame = frame;
        window.message = message.then(Box::default);
        let size = window.back.as_ref().map_or([a[2], a[3]], |back| [back.width, back.height]);
        let mut surface = Surface::new(size[0], size[1], 32).context("text window size")?;
        window.clear(&mut surface);
        let look = Look::new(2, [-1; 2], if plain { 0 } else { a[9] });
        Ok(self.add_panel(Panel::Text(window), [a[0], a[1]], Some(surface), &look))
    }
    fn window_home(&mut self, id: i32) {
        let width = self.widgets.list.get(&id).map_or(0, |w| w.cell[0]);
        if let Some(window) = self.window(id) {
            window.home(width);
        }
    }
    fn clear_window(&mut self, id: i32) -> Result<()> {
        self.write_in(id, |_, window, to| {
            window.clear(to);
            Ok(())
        })?;
        Ok(())
    }
    /// Writes one character: 0 written, 1 the page is full.
    fn letter(&mut self, id: i32, c: &[u8]) -> Answer {
        let done = self.write_in(id, |player, window, to| {
            let (font, tall) = player.tall(window)?;
            if !window.room(c, tall, font.height, [to.width, to.height]) {
                return Ok(1);
            }
            window.last = c.to_vec();
            let [mut x, y] = window.pen;
            if window.down {
                let centred = window.centred && wide(c[0]);
                let before = if centred { (font.height - player.broad(c, &font)?[0]) >> 1 } else { 0 };
                let at = [x - ((tall - font.height) >> 1), y + before];
                let end = player.ink(to, at, if c == b"@" { b"@@" } else { c }, &font)?;
                window.pen[1] += window.letter + if centred { font.height } else { end[1] - at[1] };
                return Ok(0);
            }
            let y = y + tall - font.height;
            let centred = window.centred && wide(c[0]);
            if centred {
                x += (font.height - player.broad(c, &font)?[0]) >> 1;
            }
            // A sign of the player's own set stands for one wide character.
            let end = player.ink(to, [x, y], if c == b"@" { b"@@" } else { c }, &font)?;
            let step = if centred { font.height } else { end[0] - x };
            window.pen[0] += step + window.letter;
            Ok(0)
        })?;
        Ok(done.unwrap_or(1))
    }
    fn new_line(&mut self, id: i32) -> Answer {
        let done = self.write_in(id, |player, window, to| {
            let (_, tall) = player.tall(window)?;
            Ok(i32::from(!window.turn(tall, to.height)))
        })?;
        Ok(done.unwrap_or(1))
    }
    fn picture(&mut self, id: i32, name: &[u8]) -> Answer {
        let Some(picture) = self.files.picture(&decode(name), 32)? else { return Ok(2) };
        let done = self.write_in(id, |player, window, to| {
            let (font, tall) = player.tall(window)?;
            if !window.room(b"", tall, font.height, [to.width, to.height]) {
                return Ok(1);
            }
            let mut at = [window.pen[0], window.pen[1] + tall - picture.height];
            if window.down {
                at = [window.pen[0] - 1 - ((picture.width - tall) >> 1) - tall, window.pen[1]];
            }
            to.draw(&picture, Place { at, ..Place::default() }, if picture.alpha { OVER } else { COPY });
            if window.down {
                window.pen[1] += picture.height + window.letter;
            } else {
                window.pen[0] += picture.width + window.letter;
            }
            Ok(0)
        })?;
        Ok(done.unwrap_or(1))
    }
    /// Writes one line at a place: 0 in the middle, 1 centred, 2 left, 3
    /// right, 4 spread out.
    fn place_line(&mut self, id: i32, text: &[u8], place: u8) -> Result<()> {
        self.write_in(id, |player, window, to| {
            window.clear(to);
            let (font, tall) = player.tall(window)?;
            let [w, h] = player.broad(text, &font)?;
            let (m, p) = (window.margin, window.pad);
            let free = [
                to.width + p[0] + p[2] - m[0] - m[2] - w,
                to.height + p[1] + p[3] - m[1] - m[3] - h,
            ];
            let x = m[0] + match place {
                0 | 1 => free[0] / 2,
                3 => free[0],
                _ => 0,
            };
            let y = m[1] + tall - font.height + if place == 0 { free[1] / 2 } else { 0 };
            if place < 4 {
                window.pen = player.ink(to, [x, y], text, &font)?;
                return Ok(());
            }
            let count = decode(text).chars().count() as i32;
            let gap = free[0] / (count + 1);
            let mut x = x + gap + free[0] % (count + 1) / 2;
            for c in decode(text).chars() {
                let c = c.to_string();
                x = player.ink(to, [x, y], &crate::memory::encode(&c), &font)?[0] + gap;
            }
            Ok(())
        })?;
        Ok(())
    }

    // The message of the script, told by a window.

    fn passes(&mut self, id: i32) -> bool {
        let held = if *self.settings.byte(120) == 0 {
            [42, 54]
        } else {
            [29, 157]
        };
        let held = held.into_iter().any(|key| self.input.key_down(key));
        let check = self.message(id).map_or(0, |m| m.check);
        let checked = self.widgets.list.get(&check).is_some_and(Widget::checked);
        held && (*self.settings.byte(121) == 0 || self.text.read) || checked
    }
    /// Starts the present message.
    fn tell(&mut self, id: i32, fresh: bool, all: bool) -> Answer {
        if self.message(id).is_none() {
            return Ok(-1);
        }
        self.rest(id);
        self.clear_window(id)?;
        let Some(message) = self.message(id) else { return Ok(1) };
        let (name, place, check) = (message.name, message.place, message.check);
        message.second.clear();
        (message.state, message.running, message.cut) = (0, true, false);
        let names = [1, 2].map(|line| self.text.name(line).map(<[u8]>::to_vec).unwrap_or_default());
        let named = !names[0].is_empty();
        if names[1].len() > 15 {
            return Ok(2);
        }
        if let Some(window) = self.window(id) {
            window.grown = 0;
        }
        if let Some(message) = self.message(id) {
            message.second = names[1].clone();
            message.named = named;
        }
        if name != 0 {
            self.clear_window(name)?;
            if named {
                self.place_line(name, &names[0], place)?;
            }
        }
        if check != 0 {
            let on = self.text.read || *self.settings.byte(5) == 0;
            if !on {
                self.set_checked(check, false);
            }
            self.enable_widget(check, on);
        }
        self.show_widget(id, true);
        if all {
            self.finish(id)?;
            return Ok(0);
        }
        let clicked = self.input.action(19, false) || self.input.action(4, false) || self.input.button_pressed(0);
        let known = !fresh && self.text.read && *self.settings.byte(25) != 0 && !clicked;
        if self.passes(id) || known {
            self.finish(id)?;
            if let Some(message) = self.message(id) {
                (message.state, message.cut) = (4, true);
            }
        }
        Ok(0)
    }
    /// Stops the cursor of a waiting window.
    fn rest(&mut self, id: i32) {
        if let Some(message) = self.message(id) {
            let playing = std::mem::take(&mut message.playing);
            self.end_task(playing);
        }
    }
    fn wait(&mut self, id: i32) {
        let Some(message) = self.message(id) else { return };
        message.state = 2;
        let strip = message.strip;
        if strip != 0 {
            let playing = self.play_strip(strip);
            if let Some(message) = self.message(id) {
                message.playing = playing;
            }
        }
    }
    /// Takes the next part of the message; answers how the window stopped:
    /// 0 goes on, 1 to 3 waits, 5 ended.
    /// Whether a choice marks what was read.
    pub fn mark_choice(&mut self, id: i32, marks: bool) {
        if let Some(choice) = self.choice(id) {
            choice.marks = marks;
        }
    }
    fn step(&mut self, id: i32, all: bool, marks: bool) -> Answer {
        loop {
            let from = self.text.cursor;
            let Some(item) = self.text.next() else {
                return Err(anyhow::anyhow!("damaged Lucifen message").into());
            };
            let full = match &item {
                Item::Glyph(c) if c[0] == b'@' && c.len() > 1 => false,
                Item::Glyph(c) => self.letter(id, c)? == 1,
                Item::Line => self.new_line(id)? == 1,
                Item::Wait(kind) => {
                    if *kind == 3 {
                        self.mark_read();
                    }
                    if marks {
                        self.wait(id);
                        return Ok(i32::from(*kind));
                    }
                    continue;
                }
                Item::Page => {
                    self.mark_read();
                    if !marks {
                        self.end(id);
                        return Ok(5);
                    }
                    self.clear_window(id)?;
                    continue;
                }
                Item::End => {
                    self.mark_read();
                    self.end(id);
                    return Ok(5);
                }
                Item::Picture => {
                    let name = self.text.picture.clone();
                    match self.picture(id, &name) {
                        Err(halt) => {
                            self.text.cursor = from;
                            return Err(halt);
                        }
                        done => done? == 1,
                    }
                }
                Item::Size => {
                    let by = self.text.size;
                    if let Some(window) = self.window(id) {
                        window.grown += by;
                    }
                    continue;
                }
                Item::Data => continue,
            };
            if full {
                self.text.skip_page();
                self.mark_read();
                if marks {
                    self.wait(id);
                } else {
                    self.end(id);
                }
                return Ok(3);
            }
            if !all && matches!(item, Item::Glyph(_) | Item::Picture) {
                return Ok(0);
            }
        }
    }
    fn end(&mut self, id: i32) {
        self.rest(id);
        if let Some(window) = self.window(id) {
            window.grown = 0;
        }
        if let Some(message) = self.message(id) {
            (message.state, message.running) = (3, false);
        }
    }
    fn finish(&mut self, id: i32) -> Answer<()> {
        self.rest(id);
        self.step(id, true, false)?;
        self.end(id);
        Ok(())
    }
    fn clicked(&self, id: i32) -> bool {
        let Some(widget) = self.widgets.list.get(&id) else { return false };
        let at = self.input.at;
        widget.visible
            && widget.enabled
            && self.widgets.polled == 0
            && (self.input.action(19, false)
                || self.input.action(4, false)
                || self.input.button_pressed(0) && !self.widgets.order.iter().any(|own| self.hits(*own, at)))
    }
    fn tick_message(&mut self, id: i32) -> Answer<()> {
        let now = self.now;
        if self.passes(id) {
            self.finish(id)?;
            if let Some(message) = self.message(id) {
                (message.state, message.cut) = (4, true);
            }
            return Ok(());
        }
        let Some(message) = self.message(id) else { return Ok(()) };
        let (state, clicks, due) = (message.state, message.clicks, now >= message.next);
        match state {
            1 if clicks && self.clicked(id) => {
                self.step(id, true, true)?;
                return Ok(());
            }
            2 => {
                if !self.clicked(id) {
                    return Ok(());
                }
                self.rest(id);
            }
            _ => {}
        }
        let first = if self.text.read { 23 } else { 21 };
        let (whole, ms) = (*self.settings.byte(first) != 0, *self.settings.byte(first + 1));
        if let Some(message) = self.message(id) {
            message.state = 1;
            if due {
                message.next = now + u64::from(ms);
            }
        }
        if due {
            self.step(id, whole, true)?;
        }
        Ok(())
    }

    /// Goes on with everything that shows text.
    pub fn tick_panels(&mut self, h: &mut dyn HostServices) -> Answer<()> {
        let telling: Vec<i32> = (self.widgets.list.iter())
            .filter(|(_, widget)| {
                widget.enabled
                    && matches!(&widget.sort, Sort::Other(panel)
                        if matches!(&**panel, Panel::Text(Window { message: Some(m), .. }) if m.running))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in telling {
            match self.tick_message(id) {
                Err(crate::player::Halt::Wait) => {}
                done => done?,
            }
        }
        self.tick_entry(h)?;
        if let Some(error) = self.problem.take() {
            return Err(error.into());
        }
        Ok(())
    }

    // Choices.

    fn add_choice(&mut self, a: &Args) -> i32 {
        let choice = Choice {
            font: a[5],
            size: [a[2], a[3]],
            gap: a[4],
            margin: [8; 4],
            pad: [0; 2],
            ground: Ground { framed: true, colour: 0, opacity: 0x80 },
            frames: Default::default(),
            cells: 1,
            pressed: false,
            disabled: false,
            colours: [0xFF_FFFF, 0xFF_FFFF, 0xFFFF, 9_474_192],
            ramps: [[0xFF_FFFF; 2], [0xFF_FFFF; 2], [0xFFFF; 2], [11_579_568, 5_855_577]],
            highlight: (0, 0),
            shift: [0; 2],
            items: vec![],
            ends: [None; 2],
            pointed: None,
            chosen: -1,
            until: 0,
            marks: false,
            held: false,
            stand: None,
        };
        self.add_panel(Panel::Choice(choice), [a[0], a[1]], None, &Look::new(2, [-1; 2], a[6]))
    }
    fn drop_items(&mut self, id: i32) {
        let Some(mut choice) = (match self.take_panel(id) {
            Some(Panel::Choice(choice)) => Some(choice),
            Some(other) => {
                self.give_panel(id, other);
                None
            }
            None => None,
        }) else {
            return;
        };
        let ends = choice.ends.iter_mut().filter_map(Option::take);
        for (layer, surface) in choice.items.drain(..).map(|item| (item.layer, item.surface)).chain(ends) {
            self.stage.detach(layer);
            self.stage.layers.remove(&layer);
            self.stage.surfaces.remove(&surface);
        }
        (choice.pointed, choice.chosen, choice.held, choice.until) = (None, -1, false, 0);
        // The next items stand around the same height, unless it was moved.
        if let Some([middle, top]) = choice.stand.take()
            && let Some(widget) = self.widgets.list.get_mut(&id)
            && widget.at[1] == top
        {
            widget.at[1] = middle;
        }
        self.give_panel(id, Panel::Choice(choice));
    }
    /// The bitmap of an item: its states side by side.
    fn draw_item(&mut self, choice: &Choice, n: usize, text: &[u8], disabled: bool) -> Result<Surface> {
        let count = choice.count();
        let back = choice.ground.compose(&choice.frames[0]);
        let source = back.as_ref().map_or(1, |_| choice.cells.max(1));
        let size = back.as_ref().map_or(choice.size, |back| [back.width / source, back.height]);
        let mut to = Surface::new(size[0] * count, size[1], 32).context("choice size")?;
        to.alpha = true;
        match &back {
            None => {
                to.fill(choice.ground.plain(), None);
            }
            Some(back) => {
                for cell in 0..count {
                    let from = cell.min(source - 1) * size[0];
                    let from = Rect::new(from, 0, from + size[0], size[1]);
                    to.draw(back, Place { at: [cell * size[0], 0], from: Some(from), ..Place::default() }, COPY);
                }
                if !back.alpha {
                    to.fill_alpha(255, None);
                }
            }
        }
        let m = choice.margin;
        if choice.highlight.0 != 0 {
            let mut colour = choice.highlight.1;
            if choice.highlight.0 == 1 {
                colour = colour & 0xFF_FFFF | i32::from(choice.ground.opacity) << 24;
            }
            for cell in 1..2 + i32::from(choice.pressed) {
                let left = cell * size[0];
                to.fill(colour, Some(Rect::new(left + m[0], m[1], left + size[0] - m[2], size[1] - m[3])));
            }
        }
        let read = choice.marks && self.choice_mark(n as i32).is_some_and(|mark| self.flag(mark, 1));
        let usual = if disabled { 3 } else { usize::from(read) };
        let font = self.sketch(choice.font)?;
        for cell in 0..count {
            let look = match cell {
                1 | 2 if !disabled && (cell == 1 || choice.pressed) => 2,
                _ => usual,
            };
            let mut font = font.clone();
            if font.ramp.is_some() {
                font.ramp = Some(choice.ramps[look].map(|c| {
                    let [r, g, b, _] = crate::surface::rgba(c);
                    [r, g, b]
                }));
            } else {
                let [r, g, b, _] = crate::surface::rgba(choice.colours[look]);
                font.colour = [r, g, b];
            }
            let shift = if cell == 2 && choice.pressed { choice.shift } else { [0; 2] };
            let at = [cell * size[0] + m[0] + choice.pad[0] + shift[0], m[1] + choice.pad[1] + shift[1]];
            self.ink(&mut to, at, text, &font)?;
        }
        Ok(to)
    }
    fn add_item(&mut self, id: i32, text: &[u8], disabled: bool) -> Answer {
        let Some(widget) = self.widgets.list.get(&id) else { return Ok(4) };
        let (at, priority, visible) = (widget.at, widget.priority, widget.visible);
        let (screen, overlay) = (widget.screen, widget.overlay);
        let Some(Panel::Choice(mut choice)) = self.take_panel(id) else { return Ok(4) };
        let now = (std::mem::replace(&mut self.widgets.screen, screen), std::mem::replace(&mut self.widgets.overlay, overlay));
        let look = Look::new(2, [-1; 2], priority);
        let n = choice.items.len();
        let mut size = choice.size;
        let drawn = self.draw_item(&choice, n, text, disabled).map(|bitmap| {
            size = [bitmap.width / choice.count(), bitmap.height];
            let mut keep = |bitmap: Surface, size: [i32; 2]| {
                let surface = self.add_surface(bitmap);
                self.stage.tags.remove(&surface);
                (self.widget_layer(surface, size, at, &look), surface)
            };
            let (layer, surface) = keep(bitmap, size);
            let state = if disabled { 3 } else { 0 };
            choice.items.push(Option_ { text: text.to_vec(), disabled, layer, surface, state });
            for end in 0..2 {
                if choice.ends[end].is_none()
                    && let Some(mut back) = choice.ground.compose(&choice.frames[end + 1])
                {
                    back.alpha = true;
                    let size = [back.width, back.height];
                    choice.ends[end] = Some(keep(back, size));
                }
            }
        });
        (self.widgets.screen, self.widgets.overlay) = now;
        // The items stand around the height the script gave.
        let extent = |end: Option<(i32, i32)>| {
            end.and_then(|(_, surface)| self.stage.surfaces.get(&surface)).map_or(0, |s| s.height)
        };
        let ends = choice.ends.map(extent);
        let gap = if choice.ends.iter().all(Option::is_none) { choice.gap } else { 0 };
        let count = choice.items.len() as i32;
        let total = count * size[1] + (count - 1) * gap + ends[0] + ends[1];
        let middle = choice.stand.filter(|[_, top]| *top == at[1]).map_or(at[1], |[middle, _]| middle);
        let top = middle - total / 2;
        choice.stand = Some([middle, top]);
        let mut y = top;
        let mut put = |layer: i32, high: i32| {
            if let Some(layer) = self.stage.layers.get_mut(&layer) {
                (layer.at, layer.visible) = ([at[0], y], visible);
            }
            y += high;
        };
        if let Some((layer, _)) = choice.ends[0] {
            put(layer, ends[0]);
        }
        for item in &choice.items {
            put(item.layer, size[1] + gap);
        }
        if let Some((layer, _)) = choice.ends[1] {
            put(layer, ends[1]);
        }
        if let Some(widget) = self.widgets.list.get_mut(&id) {
            (widget.at[1], widget.cell) = (top, [size[0], total]);
        }
        choice.size = size;
        if let Some(item) = choice.items.last().filter(|item| item.state != 0) {
            let cell = choice.cell(item);
            show_cell(self.stage.layers.get_mut(&item.layer), cell, size);
        }
        self.give_panel(id, Panel::Choice(choice));
        drawn?;
        Ok(0)
    }
    fn set_item(&mut self, id: i32, n: usize, state: u8) -> bool {
        let Some(choice) = self.choice(id) else { return false };
        let Some(item) = choice.items.get_mut(n) else { return false };
        item.state = state;
        let (layer, item, size) = (item.layer, item.clone(), choice.size);
        let cell = choice.cell(&item);
        show_cell(self.stage.layers.get_mut(&layer), cell, size);
        true
    }
    /// Moves the mark to an item; none takes it away.
    fn point(&mut self, id: i32, to: Option<usize>) {
        let Some(choice) = self.choice(id) else { return };
        let old = std::mem::replace(&mut choice.pointed, to);
        choice.until = 0;
        if old == to {
            return;
        }
        if let Some(old) = old {
            self.set_item(id, old, 0);
        }
        if let Some(new) = to {
            self.set_item(id, new, 1);
        }
    }
    fn item_at(&self, id: i32, at: [i32; 2]) -> Option<usize> {
        let widget = self.widgets.list.get(&id)?;
        let Sort::Other(panel) = &widget.sort else { return None };
        let Panel::Choice(choice) = &**panel else { return None };
        let m = choice.margin;
        choice.items.iter().position(|item| {
            !item.disabled
                && self.stage.layers.get(&item.layer).is_some_and(|layer| {
                    let [x, y] = layer.at;
                    Rect::new(x + m[0], y + m[1], x + choice.size[0] - m[2], y + choice.size[1] - m[3]).holds(at[0], at[1])
                })
        })
    }
    fn choose_item(&mut self, id: i32, n: usize) {
        if let Some(mark) = self.choice(id).is_some_and(|c| c.marks).then(|| self.choice_mark(n as i32)).flatten() {
            self.set_flag(mark, 1, true);
        }
        let result = self.widgets.list.get(&id).map_or(-1, |w| w.result);
        if let Some(choice) = self.choice(id) {
            choice.chosen = n as i32;
        }
        if result >= 0 {
            self.give_result(result + n as i32);
        }
        self.point(id, None);
    }
    /// Whether the window of the present question knows what was read.
    pub fn refresh_choice(&mut self) -> Result<()> {
        let known = self.text.choice_mark.kind < 2;
        let id = self.question;
        if let Some(choice) = self.choice(id) {
            choice.marks = known;
        }
        Ok(())
    }
    pub fn unload_choice(&mut self) -> Result<()> {
        let id = self.question;
        if let Some(choice) = self.choice(id) {
            choice.marks = false;
        }
        Ok(())
    }
    /// Draws all items again after the look changed.
    fn redraw_items(&mut self, id: i32) -> Result<()> {
        let Some(choice) = self.choice(id).map(|c| Choice::clone(c)) else { return Ok(()) };
        for (n, item) in choice.items.iter().enumerate() {
            let bitmap = self.draw_item(&choice, n, &item.text, item.disabled)?;
            self.stage.surfaces.insert(item.surface, bitmap);
        }
        for end in 0..2 {
            if let Some((_, surface)) = choice.ends[end]
                && let Some(back) = choice.ground.compose(&choice.frames[end + 1])
            {
                self.stage.surfaces.insert(surface, back);
            }
        }
        Ok(())
    }

    // Lists.

    fn add_list(&mut self, a: &Args) -> Answer {
        let more = a[11] != 0xFFFF;
        let check = if more { self.optional(a[12])? } else { String::new() };
        let check = if check.is_empty() { None } else { self.files.picture(&check, 32)? };
        let (gap, priority) = if more { (a[13], a[14]) } else { (3, 0) };
        let high = self.sketch(a[2])?.height;
        let side = check.as_ref().map_or(0, |check| check.width / 4);
        let height = if a[4] < 0 { -(gap + a[4] * (high + gap)) } else { a[4] };
        let look = Look::new(if more { a[11] & 255 } else { 2 }, [-1; 2], priority);
        let slider = Args2 {
            at: [a[9], a[10]],
            grip: self.text(a[5])?,
            caps: [a[6], a[7]],
            down: true,
            look: Look::new(look.mode, [-1; 2], priority),
            ..Args2::default()
        };
        let slider = self.add_slider(&slider)?;
        if slider == 0 {
            return Ok(0);
        }
        let [back, line, select] = self.paint.list;
        let list = List {
            font: a[2],
            slider,
            length: a[8],
            gap,
            check,
            back,
            line,
            select,
            rows: vec![],
            faces: false,
            value: -1,
            pointed: -1,
            scroll: 0,
        };
        let surface = Surface::new(a[3] + side, height, 32).context("list size")?;
        let id = self.add_panel(Panel::List(list), [a[0], a[1]], Some(surface), &look);
        if let Some(Sort::Slider(own)) = self.widgets.list.get_mut(&slider).map(|w| &mut w.sort) {
            own.list = id;
        }
        self.draw_rows(id)?;
        Ok(id)
    }
    fn lay_list(&mut self, id: i32) -> Result<()> {
        let height = self.widgets.list.get(&id).map_or(0, |w| w.cell[1]);
        let Some(list) = self.rows(id) else { return Ok(()) };
        let (font, gap, count) = (list.font, list.gap, list.rows.len() as i32);
        let (slider, length) = (list.slider, list.length);
        (list.pointed, list.scroll) = (-1, 0);
        let high = self.sketch(font)?.height;
        let all = if count == 0 { height } else { count * (high + gap) - gap };
        self.lay_slider(slider, length, all, height, 0, 0, 1);
        self.draw_rows(id)
    }
    fn draw_rows(&mut self, id: i32) -> Result<()> {
        let Some(surface) = self.widgets.list.get(&id).map(|w| w.surface) else { return Ok(()) };
        let Some(list) = self.rows(id).map(|list| List::clone(list)) else { return Ok(()) };
        let font = self.sketch(list.font)?;
        let Some(mut to) = self.stage.surfaces.remove(&surface) else { return Ok(()) };
        let done = (|| {
            to.fill(list.back, None);
            let side = list.check.as_ref().map_or(0, |check| check.width / 4);
            let (high, count) = (font.height, list.rows.len() as i32);
            let (w, h) = (to.width, to.height);
            for (n, row) in (0..).zip(&list.rows) {
                let y = n * (high + list.gap) - list.scroll;
                if y <= -high {
                    continue;
                }
                if y >= h {
                    break;
                }
                if n == list.value {
                    to.fill(list.select, Some(Rect::new(side, y, w, y + high)));
                }
                if let Some(check) = &list.check {
                    let cell = 2 * i32::from(row.on) + i32::from(list.pointed - count == n);
                    let from = Rect::new(cell * side, 0, (cell + 1) * side, check.height);
                    let at = [0, y + (high - check.height) / 2];
                    to.draw(check, Place { at, from: Some(from), ..Place::default() }, COPY);
                }
                if n == list.pointed {
                    for edge in [
                        Rect::new(side, y, w, y + 1),
                        Rect::new(side, y + 1, side + 1, y + high),
                        Rect::new(side + 1, y + high - 1, w, y + high),
                        Rect::new(w - 1, y + 1, w, y + high - 1),
                    ] {
                        to.fill(list.line, Some(edge));
                    }
                }
                let mut font = font.clone();
                if let Some(face) = &row.face {
                    font.face.clone_from(face);
                }
                self.ink(&mut to, [side + 2, y], &row.text, &font)?;
            }
            Ok(())
        })();
        to.version += 1;
        self.stage.surfaces.insert(surface, to);
        done
    }
    fn point_row(&mut self, id: i32, row: i32) {
        if let Some(list) = self.rows(id)
            && list.pointed != row
        {
            list.pointed = row;
            let done = self.draw_rows(id);
            self.note(done);
        }
    }
    fn take_row(&mut self, id: i32, row: i32) {
        let result = self.widgets.list.get(&id).map_or(-1, |w| w.result);
        let Some(list) = self.rows(id) else { return };
        let count = list.rows.len() as i32;
        if row >= count {
            let Some(row) = list.rows.get_mut((row - count) as usize) else { return };
            row.on = !row.on;
        } else if row >= 0 && list.value != row {
            list.value = row;
        } else {
            return;
        }
        if result >= 0 {
            self.give_result(result);
        }
        let done = self.draw_rows(id);
        self.note(done);
    }
    /// Scrolls until a row shows.
    fn reach_row(&mut self, id: i32, row: i32) -> Result<()> {
        let height = self.widgets.list.get(&id).map_or(0, |w| w.cell[1]);
        let Some(list) = self.rows(id) else { return Ok(()) };
        let (font, gap, slider, scroll) = (list.font, list.gap, list.slider, list.scroll);
        let high = self.sketch(font)?.height;
        let y = row * (high + gap) - scroll;
        if y < 0 {
            self.slide_to(slider, scroll + y);
        } else if y + high > height {
            self.slide_to(slider, scroll + y + high - height);
        }
        self.draw_rows(id)
    }
    pub fn scroll_panel(&mut self, id: i32, to: i32) {
        if let Some(list) = self.rows(id) {
            list.scroll = to.max(0);
            let done = self.draw_rows(id);
            self.note(done);
        }
    }

    // Entries.

    fn add_entry(&mut self, a: &Args, lines: i32) -> Answer {
        let (width, gap, pad, frame, priority) = match given(a[5]) {
            _ if lines == 1 => (a[3], 0, a[5], a[6] != 0, a[7]),
            None => (a[4], 2, 2, true, 0),
            Some(gap) => (a[4], gap, a[6], a[7] != 0, a[8]),
        };
        let high = self.sketch(a[2])?.height;
        let edge = pad + i32::from(frame);
        let size = [width, high + 2 * edge + (lines - 1) * (gap + high)];
        let columns = 2 * ((width - 2 * edge) / high);
        let limit = if lines == 1 && a[4] == 0 { columns.max(1) } else if lines == 1 { a[4].clamp(1, 4096) } else { lines * (columns + 1) } as usize;
        let memory = self.machine.memory.store(&vec![0; limit + 1])?;
        let entry = Entry {
            font: a[2],
            text: vec![],
            limit,
            lines,
            columns,
            gap,
            pad,
            frame,
            cursor: 0,
            colour: self.paint.cursor,
            held: false,
            memory,
            since: self.now,
            lit: false,
        };
        let surface = Surface::new(size[0], size[1], 32).context("entry size")?;
        let id = self.add_panel(Panel::Entry(entry), [a[0], a[1]], Some(surface), &Look::new(2, [-1; 2], priority));
        self.draw_entry(id)?;
        Ok(id)
    }
    fn draw_entry(&mut self, id: i32) -> Result<()> {
        let Some(surface) = self.widgets.list.get(&id).map(|w| w.surface) else { return Ok(()) };
        let focused = self.widgets.focus == id;
        let Some(entry) = self.entry(id).map(|entry| Entry::clone(entry)) else { return Ok(()) };
        let font = self.sketch(entry.font)?;
        let mut bytes = entry.text.clone();
        bytes.push(0);
        self.machine.memory.write(entry.memory, &bytes)?;
        let Some(mut to) = self.stage.surfaces.remove(&surface) else { return Ok(()) };
        let (w, h) = (to.width, to.height);
        to.fill(0, None);
        if entry.frame {
            let (dark, light) = (i32::MIN, 0x80FF_FFFF_u32 as i32);
            to.fill(dark, Some(Rect::new(0, 0, w - 1, 1)));
            to.fill(dark, Some(Rect::new(0, 1, 1, h - 1)));
            to.fill(light, Some(Rect::new(0, h - 1, w, h)));
            to.fill(light, Some(Rect::new(w - 1, 0, w, h)));
        }
        let edge = entry.pad + i32::from(entry.frame);
        let mut place = [edge; 2];
        let done = (|| {
            for (n, line) in (0..).zip(entry.split()) {
                let y = edge + n * (font.height + entry.gap);
                let text = &entry.text[line.clone()];
                self.ink(&mut to, [edge, y], text, &font)?;
                if line.contains(&entry.cursor) || line.end == entry.cursor {
                    let before = &entry.text[line.start..entry.cursor];
                    let x = if before.is_empty() { 0 } else { self.broad(before, &font)?[0] };
                    place = [edge + x, y];
                }
            }
            Ok(())
        })();
        if focused && entry.lit {
            let colour = entry.colour | 0xFF00_0000_u32 as i32;
            to.fill(colour, Some(Rect::new(place[0], place[1], place[0] + 2, place[1] + font.height)));
        }
        to.version += 1;
        self.stage.surfaces.insert(surface, to);
        if let Some(at) = self.widgets.list.get(&id).map(|w| w.at)
            && focused
        {
            self.paint.area = [at[0] + place[0], at[1] + place[1], 2, font.height];
        }
        done
    }
    fn tick_entry(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let id = self.widgets.focus;
        let active = self.entry(id).is_some_and(|entry| !entry.held);
        if !active {
            if let Some(session) = self.paint.session.take() {
                h.release_text_input_session(self.client, session)?;
            }
            return Ok(());
        }
        let spec = TextInputSessionSpec {
            capture: true,
            cursor_area: Some(self.paint.area),
            max_committed_bytes: 4096,
            ..TextInputSessionSpec::default()
        };
        let session = match self.paint.session {
            Some(session) => session,
            None => {
                let session = h.open_text_input_session(self.client, spec.clone())?;
                self.paint.session = Some(session);
                session
            }
        };
        let info = h.text_input_session_info(self.client, session)?;
        if info.spec.cursor_area != spec.cursor_area {
            h.configure_text_input_session(self.client, session, spec)?;
        }
        let typed = h.take_text_input_committed(self.client, session)?;
        let now = self.now;
        let Some(entry) = self.entry(id) else { return Ok(()) };
        let mut changed = false;
        for c in typed.chars().filter(|c| !c.is_control() || *c == '\n') {
            let bytes = if c == '\n' && entry.lines == 1 { continue } else { crate::memory::encode(c.encode_utf8(&mut [0; 4])).into_owned() };
            changed |= entry.insert(&bytes);
        }
        let lit = (now.saturating_sub(entry.since) / 500).is_multiple_of(2);
        changed |= std::mem::replace(&mut entry.lit, lit) != lit;
        if changed { self.draw_entry(id) } else { Ok(()) }
    }

    // What the mouse and the keys do.

    pub fn panel_in(&mut self, id: i32) {
        let from_keys = self.widgets.focus == id && self.widgets.over != id;
        if let Some(choice) = self.choice(id) {
            if from_keys {
                let first = choice.items.iter().position(|item| !item.disabled);
                self.point(id, first);
            }
        } else if let Some(list) = self.rows(id) {
            if from_keys {
                let row = list.value.max(0);
                self.point_row(id, row);
            }
        } else if let Some(entry) = self.entry(id) {
            entry.lit = true;
            let done = self.draw_entry(id);
            self.note(done);
        }
    }
    pub fn panel_out(&mut self, id: i32) {
        self.point(id, None);
        self.point_row(id, -1);
        if self.entry(id).is_some() {
            let done = self.draw_entry(id);
            self.note(done);
        }
    }
    pub fn panel_click(&mut self, id: i32) -> bool {
        let (at, pressed, down) = (self.input.at, self.input.button_pressed(0), self.input.button_down(0));
        let Some(widget) = self.widgets.list.get(&id) else { return false };
        let own = [at[0] - widget.at[0], at[1] - widget.at[1]];
        if self.choice(id).is_some() {
            let over = self.item_at(id, at);
            let state = over.and_then(|n| self.choice(id)?.items.get(n).map(|item| item.state));
            if self.choice(id).is_some_and(|c| c.pointed != over) {
                self.point(id, over);
                if !pressed {
                    return false;
                }
            }
            let Some(n) = over else { return false };
            let cell = self.choice(id).is_some_and(|c| c.pressed);
            return match state {
                Some(2) if !down => {
                    self.choose_item(id, n);
                    true
                }
                Some(2) => true,
                _ if pressed && cell => {
                    self.set_item(id, n, 2);
                    true
                }
                _ if pressed => {
                    self.choose_item(id, n);
                    true
                }
                _ => false,
            };
        }
        if let Some(list) = self.rows(id) {
            let (font, gap, slider, scroll) = (list.font, list.gap, list.slider, list.scroll);
            let side = list.check.as_ref().map_or(0, |check| check.width / 4);
            let count = list.rows.len() as i32;
            let Ok(font) = self.sketch(font) else { return false };
            let mut row = (own[1] + scroll) / (font.height + gap);
            if row >= count {
                row = -1;
            } else if own[0] < side {
                row += count;
            }
            self.point_row(id, row);
            let wheel = self.input.wheel;
            if wheel != 0
                && let Some(Sort::Slider(s)) = self.widgets.list.get(&slider).map(|w| &w.sort)
            {
                let to = s.value - wheel * s.page.max(1);
                self.slide_to(slider, to);
                return true;
            }
            if pressed && row >= 0 {
                self.take_row(id, row);
            }
            return pressed;
        }
        if pressed && self.entry(id).is_some() {
            self.set_focus(id);
            let now = self.now;
            let done = self.touch_entry(id, own, now);
            self.note(done);
            return true;
        }
        false
    }
    fn touch_entry(&mut self, id: i32, at: [i32; 2], now: u64) -> Result<()> {
        let Some(entry) = self.entry(id).map(|entry| Entry::clone(entry)) else { return Ok(()) };
        let font = self.sketch(entry.font)?;
        let edge = entry.pad + i32::from(entry.frame);
        let lines = entry.split();
        let n = ((at[1] - edge).max(0) / (font.height + entry.gap)) as usize;
        let line = lines.get(n.min(lines.len() - 1)).cloned().unwrap_or(0..0);
        let mut cursor = line.start;
        while cursor < line.end {
            let next = cursor + if wide(entry.text[cursor]) { 2 } else { 1 };
            let [from, to] = [cursor, next].map(|end| self.broad(&entry.text[line.start..end], &font).map_or(0, |s| s[0]));
            if at[0] - edge < (from + to) / 2 {
                break;
            }
            cursor = next;
        }
        if let Some(entry) = self.entry(id) {
            (entry.cursor, entry.since) = (cursor, now);
        }
        self.draw_entry(id)
    }
    pub fn panel_key(&mut self, id: i32) -> bool {
        let step = i32::from(self.input.action(1, false)) - i32::from(self.input.action(0, false));
        let confirm = self.input.action(4, false);
        let now = self.now;
        if let Some(choice) = self.choice(id) {
            let Some(n) = choice.pointed else { return false };
            if choice.until != 0 {
                if now > choice.until {
                    self.choose_item(id, n);
                }
                return true;
            }
            if confirm {
                if choice.pressed {
                    self.set_item(id, n, 2);
                    if let Some(choice) = self.choice(id) {
                        choice.until = now + 100;
                    }
                } else {
                    self.choose_item(id, n);
                }
                return true;
            }
            if step == 0 {
                return false;
            }
            let mut to = n as i32 + step;
            while let Some(item) = usize::try_from(to).ok().and_then(|n| choice.items.get(n)) {
                if !item.disabled {
                    self.point(id, Some(to as usize));
                    return true;
                }
                to += step;
            }
            return false;
        }
        if let Some(list) = self.rows(id) {
            let count = list.rows.len() as i32;
            if count == 0 {
                return false;
            }
            let now = if list.pointed >= count { list.pointed - count } else { list.pointed.max(0) };
            let has_check = list.check.is_some();
            if confirm {
                self.take_row(id, now);
                return true;
            }
            if has_check && self.input.key_pressed(57) {
                self.take_row(id, now + count);
                return true;
            }
            let to = if self.input.key_pressed(199) {
                0
            } else if self.input.key_pressed(207) {
                count - 1
            } else if step != 0 {
                (now + step).clamp(0, count - 1)
            } else {
                return false;
            };
            if let Some(list) = self.rows(id) {
                list.pointed = to;
            }
            let done = self.reach_row(id, to);
            self.note(done);
            return true;
        }
        let input = std::mem::take(&mut self.input);
        let done = self.entry(id).is_some_and(|entry| entry.press(&input, now));
        self.input = input;
        if done {
            let done = self.draw_entry(id);
            self.note(done);
        }
        done
    }
    pub fn hold_panel(&mut self, id: i32, on: bool) {
        if let Some(choice) = self.choice(id) {
            choice.held = on;
        } else if let Some(entry) = self.entry(id) {
            entry.held = on;
        }
    }
    pub fn panel_set(&mut self, id: i32, to: i32) -> Answer {
        if self.window(id).is_some() {
            if to == 0 {
                return Ok(0);
            }
            let text = self.machine.memory.raw(to)?.to_vec();
            let mut at = 0;
            while at < text.len() {
                let c = text[at];
                let mut size = if wide(c) { 2 } else { 1 };
                let full = if matches!(c, 10 | 13) {
                    size += usize::from(c == 13 && text.get(at + 1) == Some(&10));
                    self.new_line(id)?
                } else {
                    self.letter(id, &text[at..(at + size).min(text.len())])?
                };
                if full == 1 {
                    break;
                }
                at += size;
            }
            return Ok(0);
        }
        if let Some(list) = self.rows(id) {
            list.value = if to < list.rows.len() as i32 { to } else { -1 };
            let value = list.value;
            if value >= 0 { self.reach_row(id, value)? } else { self.draw_rows(id)? }
            return Ok(0);
        }
        if self.entry(id).is_some() {
            if to == 0 {
                return Ok(1);
            }
            let text = self.machine.memory.raw(to)?.to_vec();
            if let Some(entry) = self.entry(id) {
                entry.text.clear();
                entry.cursor = 0;
                let mut at = 0;
                while at < text.len() {
                    let size = if wide(text[at]) { 2 } else { 1 };
                    if !entry.insert(&text[at..(at + size).min(text.len())]) {
                        break;
                    }
                    at += size;
                }
                entry.cursor = 0;
            }
            self.draw_entry(id)?;
            return Ok(0);
        }
        Ok(-1)
    }

    /// Native functions of text widgets.
    pub fn panel_call(&mut self, id: u32, a: Args) -> Answer {
        let (one, two) = (a[0], a[1]);
        match id {
            0x2AB => self.add_entry(&a, 1),
            // `[x, y, font, width, pad, frame, priority]`: as long as fits.
            0x2AC => {
                let (pad, frame, priority) = match given(a[4]) {
                    Some(pad) => (pad, a[5], a[6]),
                    None => (2, 1, 0),
                };
                let mut own = a;
                (own[4], own[5], own[6], own[7]) = (0, pad, frame, priority);
                self.add_entry(&own, 1)
            }
            0x2AD => self.add_entry(&a, a[3].clamp(1, 256)),
            0x2B1 | 0x2B2 => self.add_window(&a, id == 0x2B2),
            0x2B3 => Ok(self.add_choice(&a)),
            0x2B5 => self.add_list(&a),
            0x2E0 => {
                self.paint.cursor = (one & 255) << 16 | (two & 255) << 8 | a[2] & 255;
                Ok(0)
            }
            // Colours of the input method's own display, which the host draws.
            0x2E1 | 0x2E2 => Ok(0),
            0x2E3 => {
                self.paint.list = [one, two, a[2]];
                Ok(0)
            }
            0x2E4 => {
                let size = match self.widgets.list.get(&one).map(|w| &w.sort) {
                    Some(Sort::Slider(s)) => Some([s.range, s.page]),
                    _ => None,
                };
                let [range, page] = size.unwrap_or_default();
                self.set(two, range)?;
                self.set(a[2], page)?;
                Ok(size.is_some().into())
            }
            0x2E6 => {
                let margin = [two, a[2], a[3], a[4]];
                if let Some(choice) = self.choice(one) {
                    (choice.margin, choice.pad) = (margin, [a[5], a[6]]);
                    return Ok(1);
                }
                let Some(window) = self.window(one) else { return Ok(0) };
                window.margin = margin;
                window.pad = [a[5], a[6], a[7], a[8]];
                self.window_home(one);
                Ok(1)
            }
            0x2E7 => {
                if let Some(choice) = self.choice(one) {
                    choice.font = two;
                    return Ok(0);
                }
                let Some(window) = self.window(one) else { return Ok(-1) };
                window.font = two;
                Ok(0)
            }
            // `[widget, framed, colour, opacity]`
            0x2E8 => {
                let ground = Ground { framed: two & 255 != 0, colour: a[2] & 0xFF_FFFF, opacity: a[3] as u8 };
                let same = |old: &Ground| {
                    old.framed == ground.framed && old.colour == ground.colour && old.opacity == ground.opacity
                };
                if let Some(choice) = self.choice(one) {
                    if same(&choice.ground) {
                        return Ok(-1);
                    }
                    choice.ground = ground;
                    self.redraw_items(one)?;
                    return Ok(0);
                }
                let Some(window) = self.window(one) else { return Ok(-1) };
                if same(&window.ground) {
                    return Ok(-1);
                }
                let name = window.message.as_ref().map_or(0, |m| m.name);
                for id in [one, name] {
                    if let Some(window) = self.window(id) {
                        window.ground = ground.clone();
                        window.back = window.ground.compose(&window.frame);
                    }
                }
                Ok(0)
            }
            0x2E9 => Ok((self.window(one).is_some() || self.choice(one).is_some()).into()),
            0x2EA => {
                if self.window(one).is_some() {
                    self.clear_window(one)?;
                } else if self.choice(one).is_some() {
                    self.drop_items(one);
                } else {
                    return Ok(0);
                }
                Ok(1)
            }
            0x2EB => {
                let at = if self.choice(one).is_some() {
                    let part = usize::try_from(a[3]).ok().and_then(|n| {
                        let choice = self.choice(one)?;
                        let item = choice.items.get(n)?;
                        Some((item.layer, choice.size, choice.margin))
                    });
                    let Some((layer, size, margin)) = part else { return Ok(0) };
                    let at = self.stage.layers.get(&layer).map_or([0; 2], |layer| layer.at);
                    [at[0] + size[0] + (margin[2] >> 2) - margin[2] + 1, at[1] + size[1] / 2]
                } else {
                    let Some(window) = self.window(one).map(|w| Window::clone(w)) else { return Ok(0) };
                    let (_, tall) = self.tall(&window)?;
                    if window.down {
                        [window.pen[0] - ((tall - a[3]) >> 1) - a[3], window.pen[1]]
                    } else {
                        [window.pen[0], window.pen[1] + tall - a[4]]
                    }
                };
                self.set(two, at[0])?;
                self.set(a[2], at[1])?;
                Ok(1)
            }
            // `[list, text, face, show]`
            0x2EC => {
                let text = if two == 0 { None } else { Some(self.machine.memory.raw(two)?.to_vec()) };
                let face = if a[2] == 0 { None } else { Some(self.text(a[2])?) };
                let Some(list) = self.rows(one) else { return Ok(-1) };
                if list.rows.is_empty() {
                    list.faces = text.is_none();
                }
                let text = match (text, &face) {
                    (Some(text), _) if !list.faces => text,
                    (_, Some(face)) => crate::memory::encode(face).into_owned(),
                    (text, None) => text.unwrap_or_default(),
                };
                list.rows.push(Row { text, face, on: false });
                if a[3] != 0 {
                    self.lay_list(one)?;
                }
                Ok(0)
            }
            0x2ED => {
                if self.rows(one).is_none() {
                    return Ok(0);
                }
                if two != 0 { self.lay_list(one)? } else { self.draw_rows(one)? }
                Ok(1)
            }
            0x2EE => {
                let Some(list) = self.rows(one) else { return Ok(-1) };
                if list.check.is_none() {
                    return Ok(1);
                }
                let Some(row) = usize::try_from(two).ok().and_then(|n| list.rows.get_mut(n)) else { return Ok(2) };
                row.on = a[2] != 0;
                if a[3] != 0 {
                    self.draw_rows(one)?;
                }
                Ok(0)
            }
            0x2EF => {
                let row = usize::try_from(two).ok().and_then(|n| self.rows(one)?.rows.get(n));
                Ok(row.is_some_and(|row| row.on).into())
            }
            0x2F0 => Ok(self.rows(one).map_or(0, |list| list.pointed)),
            0x2F1 => {
                let Some(window) = self.window(one) else { return Ok(0) };
                (window.centred, window.letter, window.line) = (two != 0, a[2], a[3]);
                (window.wrap, window.hanging, window.ruby) = (a[4] != 0, a[5], a[6]);
                Ok(1)
            }
            0x2F2 => {
                let Some(window) = self.window(one) else { return Ok(0) };
                window.least = two;
                Ok(1)
            }
            0x2F3 => {
                let Some(window) = self.window(one) else { return Ok(4) };
                for (n, to) in [two, a[2]].into_iter().enumerate().filter(|(_, to)| *to >= 0) {
                    window.pen[n] = to + window.margin[n];
                }
                Ok(0)
            }
            0x2F4 => {
                if self.window(one).is_none() {
                    return Ok(9);
                }
                let frame = self.frame([two, a[2], a[3]])?;
                if let Some(window) = self.window(one) {
                    window.back = window.ground.compose(&frame);
                    window.frame = frame;
                }
                if a[4] != 0 {
                    self.clear_window(one)?;
                }
                Ok(0)
            }
            // The same from bitmaps of the script.
            0x2F5 => {
                if self.window(one).is_none() {
                    return Ok(9);
                }
                let mut frame = Frame::default();
                for (own, id) in frame.iter_mut().zip(&a[1..4]).filter(|(_, id)| **id != 0) {
                    *own = self.stage.surfaces.get(&self.widget_surface(*id)).cloned().map(Arc::new);
                }
                if frame.iter().all(Option::is_none) {
                    return Ok(1);
                }
                if let Some(window) = self.window(one) {
                    window.back = window.ground.compose(&frame);
                    window.frame = frame;
                }
                if a[4] != 0 {
                    self.clear_window(one)?;
                }
                Ok(0)
            }
            // A map of linked words, which no function here can read.
            0x2F6 => Ok(if self.window(one).is_some() { 0 } else { 2 }),
            0x2F7 => {
                let Some(window) = self.window(one) else { return Ok(5) };
                window.down = two != 0;
                self.window_home(one);
                Ok(0)
            }
            0x2F8 => {
                let Some(message) = self.message(one) else { return Ok(0) };
                message.clicks = two != 0;
                Ok(1)
            }
            0x2F9 => Ok(self.message(one).is_none().into()),
            0x2FA => {
                let Some(message) = self.message(one) else { return Ok(-1) };
                let strip = message.strip;
                if let Some(back) = self.window(one).and_then(|w| w.back.clone()) {
                    self.ground_strip(strip, &back);
                }
                self.tell(one, two != 0, false)
            }
            0x2FB => self.tell(one, true, true),
            0x2FC => {
                let Some(message) = self.message(one) else { return Ok(-1) };
                match two & 255 {
                    0 => {
                        self.rest(one);
                        self.step(one, true, true)?;
                    }
                    1 => {
                        while self.message(one).is_some_and(|m| m.running) {
                            self.rest(one);
                            if self.step(one, true, true)? > 1 {
                                break;
                            }
                        }
                    }
                    2 => self.finish(one)?,
                    3 => {
                        if message.state != 2 {
                            return Ok(1);
                        }
                        message.state = 1;
                        self.rest(one);
                    }
                    _ => return Ok(2),
                }
                Ok(0)
            }
            0x2FD => {
                let Some(message) = self.message(one) else { return Ok(0) };
                message.strip = two;
                Ok(1)
            }
            0x2FE => {
                if self.window(two).is_none() {
                    return Ok(2);
                }
                let Some(message) = self.message(one) else { return Ok(1) };
                (message.name, message.place) = (two, a[2] as u8);
                Ok(0)
            }
            0x2FF => {
                let check = matches!(self.widgets.list.get(&two).map(|w| &w.sort), Some(Sort::Check { .. }));
                let Some(message) = self.message(one) else { return Ok(1) };
                if !check {
                    return Ok(2);
                }
                message.check = two;
                Ok(0)
            }
            0x300 => Ok(self.message(one).map_or(0, |m| m.state.into())),
            0x301 => Ok(self.message(one).map_or(0, |m| m.cut.into())),
            0x302 => {
                let Some(second) = self.message(one).map(|m| m.second.clone()) else { return Ok(0) };
                if two == 0 {
                    return Ok(0);
                }
                self.machine.memory.set_raw(two, &second)?;
                Ok((!second.is_empty()).into())
            }
            0x303 => {
                let Some(choice) = self.choice(one) else { return Ok(4) };
                (choice.size, choice.disabled) = ([two, a[2]], a[3] != 0);
                choice.frames = Default::default();
                Ok(0)
            }
            // `[widget, cells, pressed, disabled, three frames]`
            0x304 => {
                if self.choice(one).is_none() {
                    return Ok(4);
                }
                let (cells, pressed, disabled) = (two, a[2] != 0, a[3] != 0);
                if !(1..=4).contains(&cells) || (pressed || disabled) && cells <= 2 || pressed && disabled && cells == 3 {
                    return Ok(1);
                }
                let mut frames = [self.frame([a[4], a[5], a[6]])?, Frame::default(), Frame::default()];
                if a[7] != -1 {
                    frames[1] = self.frame([a[7], a[8], a[9]])?;
                    frames[2] = self.frame([a[10], a[11], a[12]])?;
                }
                let Some(choice) = self.choice(one) else { return Ok(4) };
                (choice.cells, choice.pressed, choice.disabled) = (cells, pressed, disabled);
                choice.frames = frames;
                Ok(0)
            }
            0x305..=0x308 => {
                let Some(choice) = self.choice(one) else { return Ok(0) };
                match id {
                    0x305 => choice.highlight = (two as u8, a[2]),
                    0x306 => choice.colours = [two, a[2], a[3], 9_474_192],
                    0x307 => {
                        choice.ramps = [[two, a[2]], [a[3], a[4]], [a[5], a[6]], [11_579_568, 5_855_577]];
                    }
                    _ => choice.shift = [two, a[2]],
                }
                Ok(1)
            }
            0x309 => {
                if self.choice(one).is_none() {
                    return Ok(4);
                }
                let text = self.machine.memory.raw(two)?.to_vec();
                let disabled = a[3] != -1 && a[3] != 0;
                self.add_item(one, &text, disabled)
            }
            0x30A => {
                if self.choice(one).is_none() {
                    return Ok(-1);
                }
                let Ok(n) = usize::try_from(two) else { return Ok(1) };
                Ok((!self.set_item(one, n, a[2] as u8)).into())
            }
            0x30B => {
                self.unload_choice()?;
                self.question = 0;
                if self.choice(one).is_none() {
                    return Ok(1);
                }
                self.question = one;
                Ok(0)
            }
            0x30C => {
                let question = self.question;
                let marks = self.choice(question).is_some_and(|c| c.marks);
                let Some(choice) = self.choice(one) else { return Ok(-1) };
                choice.marks = marks;
                Ok(0)
            }
            0x30D..=0x310 => Ok(0),
            _ => Err(unhandled(id)),
        }
    }
}

fn show_cell(layer: Option<&mut Layer>, cell: i32, [w, h]: [i32; 2]) {
    if let Some(Layer { body: Body::Picture(picture), .. }) = layer {
        picture.part = Rect::new(cell * w, 0, (cell + 1) * w, h);
    }
}

impl Entry {
    /// Parts of the text that stand on the lines.
    fn split(&self) -> Vec<std::ops::Range<usize>> {
        let (mut out, mut from, mut at, mut column) = (vec![], 0, 0, 0);
        while at < self.text.len() {
            let c = self.text[at];
            let size = if wide(c) { 2 } else { 1 };
            if c == b'\n' {
                out.push(from..at);
                at += 1;
                (from, column) = (at, 0);
                continue;
            }
            if self.lines > 1 && column + size as i32 > self.columns {
                out.push(from..at);
                (from, column) = (at, 0);
            }
            at += size;
            column += size as i32;
        }
        out.push(from..at.min(self.text.len()));
        out
    }
    fn insert(&mut self, c: &[u8]) -> bool {
        if self.text.len() + c.len() > self.limit {
            return false;
        }
        self.text.splice(self.cursor..self.cursor, c.iter().copied());
        if self.split().len() as i32 > self.lines {
            self.text.drain(self.cursor..self.cursor + c.len());
            return false;
        }
        self.cursor += c.len();
        true
    }
    /// Where the character before a place starts.
    fn before(&self, end: usize) -> usize {
        let (mut at, mut last) = (0, 0);
        while at < end {
            last = at;
            at += if wide(self.text[at]) { 2 } else { 1 };
        }
        last
    }
    fn after(&self, at: usize) -> usize {
        match self.text.get(at) {
            Some(c) => (at + if wide(*c) { 2 } else { 1 }).min(self.text.len()),
            None => at,
        }
    }
    /// Editing keys. True when one was pressed.
    fn press(&mut self, input: &Input, now: u64) -> bool {
        let pressed = |code| input.key_pressed(code);
        let up_down = i32::from(pressed(208)) - i32::from(pressed(200));
        if pressed(14) {
            let from = self.before(self.cursor);
            self.text.drain(from..self.cursor);
            self.cursor = from;
        } else if pressed(211) {
            let to = self.after(self.cursor);
            self.text.drain(self.cursor..to);
        } else if pressed(203) {
            self.cursor = self.before(self.cursor);
        } else if pressed(205) {
            self.cursor = self.after(self.cursor);
        } else if pressed(199) {
            self.cursor = 0;
        } else if pressed(207) {
            self.cursor = self.text.len();
        } else if pressed(28) && self.lines > 1 {
            self.insert(b"\n");
        } else if up_down != 0 && self.lines > 1 {
            let lines = self.split();
            let at = lines.iter().rposition(|line| line.start <= self.cursor).unwrap_or(0);
            let Some(to) = lines.get((at as i32 + up_down).max(0) as usize) else { return true };
            let end = (to.start + self.cursor - lines[at].start).min(to.end);
            let mut cursor = to.start;
            while cursor < end {
                cursor = self.after(cursor);
            }
            self.cursor = cursor;
        } else {
            return false;
        }
        (self.since, self.lit) = (now, true);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_keep_signs_together() {
        let mut window = Window::new(1);
        (window.margin, window.pad) = ([0; 4], [0; 4]);
        window.pen = [90, 0];
        window.last = b"a".to_vec();
        // Past the limit of 80, but before the edge.
        assert!(window.room(&crate::memory::encode("。"), 10, 10, [100, 40]));
        assert_eq!(window.pen, [90, 0]);
        assert!(window.room(b"b", 10, 10, [100, 40]));
        assert_eq!(window.pen, [0, 10]);
        window.pen = [90, 30];
        assert!(!window.room(b"b", 10, 10, [100, 40]));
    }

    #[test]
    fn entries_wrap_and_edit() {
        let mut entry = Entry {
            font: 0,
            text: vec![],
            limit: 20,
            lines: 2,
            columns: 4,
            gap: 0,
            pad: 0,
            frame: false,
            cursor: 0,
            colour: 0,
            held: false,
            memory: 0,
            since: 0,
            lit: false,
        };
        for c in [&b"\x82\xa0"[..], b"a", b"\x82\xa2", b"b"] {
            assert!(entry.insert(c));
        }
        assert_eq!(entry.split(), [0..3, 3..6]);
        assert_eq!(entry.before(5), 3);
        assert_eq!(entry.after(0), 2);
        assert!(entry.insert(b"c") && !entry.insert(b"d"));
    }
}
