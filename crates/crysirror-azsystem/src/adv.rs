// SPDX-License-Identifier: MPL-2.0
//! The story: runs scripts, says their text and moves their pictures.
use crate::{
    button::{Button, Event, Strip},
    data::{CHARACTER_ORDER, CHARACTER_X, Data, at},
    files::{Answer, Halt},
    script::{Record, Script, cut, encode},
    sound::{MUSIC, SOUND, VOICE},
    stage::{Art, CANVAS, Id},
    text::{Edge, Field, Glyph, Pen, Sign, expand, flag, rgb, speaker},
    transition::{Request, Ring},
    world::{Screen, World, key, screen},
};
use anyhow::{Context, bail};
use serde_json::{Value as Json, json};
use std::{collections::VecDeque, sync::Arc};

const GROUP: u8 = 1;
const BACK: Id = (GROUP, 0);
const fn person(n: usize) -> Id {
    (GROUP, 1 + n as i32)
}
const fn front(n: usize) -> Id {
    (GROUP, 6 + n as i32)
}
const PANEL: Id = (GROUP, 9);
const TEXT: Id = (GROUP, 10);
const ICON: Id = (GROUP, 11);
const fn moving(n: usize) -> Id {
    (GROUP, 20 + n as i32)
}
const BUTTONS: [i32; 4] = [17, 18, 19, 20];

/// How a figure comes in, step by step; it leaves the other way round.
const SLIDE: [i32; 16] = [1, 1, 2, 3, 4, 5, 6, 7, 9, 10, 12, 14, 16, 18, 20, 22];
const PALE: [i32; 16] = [1, 2, 5, 9, 15, 22, 31, 43, 57, 74, 94, 118, 145, 176, 211, 250];

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// Puts back what a save says.
    Restore,
    Run,
    Text,
    /// Buttons of text or of pictures are asked about.
    Choice,
    Turn,
    Key,
    Time,
    Hidden,
    SlideIn,
    SlideOut,
    Scroll,
    Motion,
    /// The script is over and the program goes elsewhere.
    Over,
}

#[derive(Default)]
struct Slide {
    side: i32,
    who: usize,
    at: [i32; 2],
    begun: bool,
    step: i32,
    next: u64,
    interval: u64,
}

#[derive(Default)]
struct Scroll {
    way: i32,
    at: [i32; 2],
    to: [i32; 2],
    begun: bool,
    step: i32,
    next: u64,
    interval: u64,
}

#[derive(Default)]
struct Motion {
    slot: usize,
    begun: bool,
    /// It only goes on once more, then away.
    ends: bool,
}

struct Turn {
    kind: i32,
    values: [i32; 4],
    record: Record,
}

struct Choice {
    record: Record,
    count: i32,
    texts: Vec<Vec<u8>>,
    pictures: bool,
    chosen: i32,
    ready: bool,
}

pub(crate) struct Adv {
    script: Option<Arc<Script>>,
    pc: usize,
    state: State,
    after: State,
    skip: bool,
    auto: bool,
    /// Skips while the key is down.
    held: bool,
    /// The field is full; the text goes on when a key was pressed.
    full: bool,
    clear: bool,
    /// The panel stays away the next time the window is shown.
    bare: bool,
    hidden: bool,
    skip_until: u64,
    until: u64,
    extra: u64,
    /// Voices play whose end the automatic mode waits for.
    listens: bool,
    /// The channel a wait looks at.
    waits_for: Option<usize>,
    speed: i32,
    next_letter: u64,
    pen: Pen,
    waiting: VecDeque<Glyph>,
    shown: Vec<Art>,
    ink: ([i32; 2], Edge),
    cursor: [i32; 2],
    name: Vec<u8>,
    voices: Vec<u8>,
    new_voices: bool,
    slide: Slide,
    scroll: Scroll,
    motion: Motion,
    turn: Option<Turn>,
    choice: Option<Choice>,
    strips: [Option<Strip>; 8],
    icon: Option<Strip>,
    /// Numbers of the pictures that are on the layers.
    loaded: [i32; 9],
    behind: i32,
    wheel: u64,
    menu: Vec<Button>,
}

const VOICES: usize = 20 * VOICE_SIZE;
const VOICE_SIZE: usize = 56;

impl Adv {
    pub fn new() -> Self {
        Self {
            script: None,
            pc: 0,
            state: State::Run,
            after: State::Key,
            skip: false,
            auto: false,
            held: false,
            full: false,
            clear: false,
            bare: false,
            hidden: false,
            skip_until: 0,
            until: 0,
            extra: 0,
            listens: false,
            waits_for: None,
            speed: 0,
            next_letter: 0,
            pen: Pen::new(Field::from_native([0, 0, 44, 4, 26, 30, 0xff_ffff, 0])),
            waiting: VecDeque::new(),
            shown: vec![],
            ink: ([0; 2], Edge::Plain),
            cursor: [0; 2],
            name: vec![],
            voices: vec![0; VOICES],
            new_voices: false,
            slide: Slide::default(),
            scroll: Scroll::default(),
            motion: Motion::default(),
            turn: None,
            choice: None,
            strips: Default::default(),
            icon: None,
            loaded: [0; 9],
            behind: 0,
            wheel: 0,
            menu: vec![],
        }
    }
    fn tale(w: &World) -> bool {
        matches!(w.id, screen::TALE | screen::EVENT | screen::EXTRA_TALE)
    }
    fn plain(&self, w: &World) -> bool {
        self.skip || w.data.on(at::NO_EFFECTS)
    }

    // ----- the window -----

    fn field(w: &World) -> Field {
        Field::from_native(w.data.ints(at::LAYOUT))
    }
    fn text_at(w: &World) -> [i32; 2] {
        w.data.ints::<2>(at::TEXT_AT).map(|n| n - 2)
    }
    /// Lays the panel and the empty text field out anew.
    fn lay(&mut self, w: &mut World) {
        let field = Field { at: [0; 2], ..Self::field(w) };
        self.pen = Pen::new(field);
        let [x, y] = w.data.ints::<2>(at::TEXT_AT).map(|n| n - 8);
        w.data.set_ints(at::PANEL_AT, &[x, y]);
        self.empty(w);
        self.panel(w);
    }
    fn panel(&mut self, w: &mut World) {
        let [width, height] = self.pen.field.extent().map(|n| n + 16);
        let colour = self.pen.field.colour >> 1 & 0x7f_7f7f;
        let [r, g, b] = rgb(colour);
        let name = format!("panel-{width}x{height}-{colour:06x}");
        let made = w.made(&name, [width, height], || {
            let round = |x: i32, y: i32| {
                let [dx, dy] = [(x, width), (y, height)].map(|(n, size)| (8 - n).max(n - (size - 9)).max(0));
                let far = f64::from(dx * dx + dy * dy).sqrt();
                ((8.5 - far).clamp(0.0, 1.0) * 192.0) as u8
            };
            let pixels = (0..height).flat_map(|y| (0..width).map(move |x| [r, g, b, round(x, y)]));
            pixels.flatten().collect()
        });
        let shown = w.stage.get(PANEL).is_some_and(|layer| layer.shown);
        w.stage.add(PANEL, w.data.ints(at::PANEL_AT), 4098, [width, height], vec![made]);
        w.stage.show(PANEL, shown);
    }
    fn empty(&mut self, w: &mut World) {
        self.shown.clear();
        let shown = w.stage.get(TEXT).is_some_and(|layer| layer.shown);
        let [width, height] = self.pen.field.extent();
        w.stage.add(TEXT, Self::text_at(w), 4354, [width + 4, height + 6], vec![]);
        w.stage.show(TEXT, shown);
    }
    fn window(&mut self, w: &mut World, shown: bool) {
        if !shown {
            for id in [PANEL, TEXT, front(2)] {
                w.stage.show(id, false);
            }
            for id in BUTTONS {
                w.buttons.remove(&mut w.stage, id);
                w.buttons.free(id);
            }
            w.buttons.unfocus(&mut w.stage);
            return;
        }
        w.stage.place(PANEL, w.data.ints(at::PANEL_AT));
        w.stage.place(TEXT, Self::text_at(w));
        w.stage.show(PANEL, !std::mem::take(&mut self.bare) && w.data.on(at::PANEL));
        w.stage.show(TEXT, true);
        w.stage.show(front(2), self.loaded[8] != 0);
        if !w.buttons.list.contains_key(&BUTTONS[1]) {
            let first = usize::from(Self::tale(w));
            for (i, button) in std::mem::take(&mut self.menu).into_iter().enumerate().skip(first) {
                w.buttons.add(&mut w.stage, BUTTONS[i], button);
                w.enable(BUTTONS[i], true);
                w.buttons.cell(BUTTONS[i], i, 8);
            }
        }
    }
    /// The four small buttons under the text.
    fn prepare_menu(&mut self, w: &mut World) -> Answer {
        if self.menu.is_empty() {
            let second = if Self::tale(w) { "adv_exit" } else { "adv_load" };
            let menu = [("adv_save", 382), (second, 444), ("adv_log", 506), ("adv_auto", 568)];
            let menu: Vec<_> = menu.iter().map(|(name, x)| w.button(name, [*x, 460])).collect();
            self.menu = menu.into_iter().collect::<Answer<_>>()?;
        }
        Ok(())
    }

    // ----- pictures -----

    /// Describes the pictures the state asks for that are not there yet.
    fn load(&mut self, w: &mut World) -> Answer {
        self.prepare_menu(w)?;
        let event = w.data.int(at::EVENT);
        let behind = if event == 0 { w.data.int(at::BACKGROUND) } else { event };
        let back = w.numbered(behind)?;
        let behind = if back.is_some() { behind } else { 0 };
        let blocks: [usize; 8] =
            std::array::from_fn(|i| if i < 5 { at::CHARACTERS + 24 * i } else { at::FRONTS + 24 * (i - 5) });
        let mut pictures = vec![];
        for block in blocks {
            pictures.push(w.numbered(w.data.int(block))?);
        }
        if behind != self.behind {
            for slot in 0..8 {
                self.drop_motion(w, slot);
            }
            self.behind = behind;
        }
        w.data.picture_seen(behind);
        if behind != 0 {
            w.stage.add_picture(BACK, [0; 2], 2, &back);
        } else {
            w.stage.add(BACK, [0; 2], 2, CANVAS, vec![Art::solid(CANVAS, [0; 3], 255)]);
        }
        for (i, (block, picture)) in blocks.into_iter().zip(pictures).enumerate() {
            let number = if picture.is_some() { w.data.int(block) } else { 0 };
            self.loaded[i + 1] = number;
            let id = (GROUP, 1 + i as i32);
            let Some(picture) = picture else {
                w.stage.remove(id);
                continue;
            };
            w.data.picture_seen(number);
            let zoom = if i < 5 { w.data.int(block + 20) } else { 0 };
            let mut art = Art::picture(&picture);
            if zoom != 0 {
                art.size = picture.size.map(|n| n * zoom >> 8);
            }
            let order = match i {
                0..=4 => w.data.int(block + 12) + 514,
                5 | 6 => 1026,
                _ => 4100,
            };
            w.stage.add(id, [0; 2], order, art.size, vec![art]);
            w.stage.show(id, false);
        }
        Ok(())
    }
    /// Puts everything to the place the state gives it.
    fn place(&mut self, w: &mut World) {
        let event = w.data.int(at::EVENT) != 0;
        let block = if event { at::EVENT } else { at::BACKGROUND };
        w.stage.place(BACK, w.data.ints(block + 4));
        for i in 0..5 {
            w.stage.show(person(i), !event && self.loaded[i + 1] != 0);
            let [_, x, y, order, alpha] = w.data.ints(at::CHARACTERS + 24 * i);
            let Some([width, height]) = w.stage.get(person(i)).map(|layer| layer.size) else { continue };
            w.stage.order(person(i), order + 514);
            w.stage.place(person(i), [x - width / 2, CANVAS[1] + y - height]);
            w.stage.fade(person(i), alpha);
        }
        for i in 0..3 {
            w.stage.show(front(i), (!event || i == 2) && self.loaded[6 + i] != 0);
            w.stage.place(front(i), w.data.ints(at::FRONTS + 24 * i + 4));
        }
        self.window(w, w.data.on(at::WINDOW_SHOWN));
    }
    fn drop_motion(&mut self, w: &mut World, slot: usize) {
        w.stage.remove(moving(slot));
        self.strips[slot] = None;
        w.data.set_ints(at::ANIMATIONS + 32 * slot, &[0; 8]);
    }

    // ----- states -----

    fn go(&mut self, w: &mut World, mut to: State) {
        match self.state {
            State::Text => {
                if self.skip && self.full {
                    (self.full, self.clear, to) = (false, true, State::Text);
                }
                self.listens = w.sounds.speaking();
                self.until = w.now + if self.listens { 500 + self.extra } else { w.data.int(at::AUTO_WAIT).max(0) as u64 };
            }
            State::Key if to != State::Hidden => {
                w.stage.remove(ICON);
                if std::mem::take(&mut self.full) {
                    (self.clear, to) = (true, State::Text);
                }
            }
            State::Key => w.stage.remove(ICON),
            _ => {}
        }
        match to {
            State::Text => {
                self.window(w, true);
                if std::mem::take(&mut self.clear) && !w.data.on(at::KEEP_TEXT) {
                    self.empty(w);
                }
            }
            State::Choice => self.stop_skip(),
            State::Key => {
                let [x, y] = Self::text_at(w);
                if let Some(icon) = &mut self.icon {
                    (icon.frame, icon.running) = (0, true);
                    w.stage.add(ICON, [x + self.cursor[0], y + self.cursor[1]], 4610, icon.size, icon.art());
                }
            }
            _ => {}
        }
        self.state = to;
    }
    fn stop_skip(&mut self) {
        self.skip = false;
    }
    /// Ends sounds and voices that would not repeat.
    fn hush(&mut self, w: &mut World, sounds: bool) {
        for i in 0..2 {
            if sounds && !w.data.on(at::SOUNDS + 48 * i) {
                w.sounds.stop(SOUND + i, false);
            }
        }
        for i in 0..20 {
            if !w.data.on(at::VOICES + 48 * i) {
                w.sounds.stop(VOICE + i, false);
            }
        }
    }
    fn toggle_skip(&mut self, w: &mut World) {
        if self.state != State::Choice {
            (self.skip, self.auto) = (!self.skip, false);
            self.hush(w, true);
        }
    }
    fn toggle_auto(&mut self) {
        if self.state != State::Choice {
            (self.skip, self.auto) = (false, !self.auto);
        }
    }

    /// Goes on: what a click and the enter key do.
    fn forward(&mut self, w: &mut World) {
        self.stop_skip();
        self.hush(w, false);
        match self.state {
            State::Text => {
                self.write(w, usize::MAX);
                self.go(w, State::Key);
            }
            State::Key | State::Time | State::Hidden => self.go(w, State::Run),
            _ => self.hurry(),
        }
    }
    fn hurry(&mut self) {
        match self.state {
            State::SlideIn | State::SlideOut => self.slide.step = 16,
            State::Scroll => self.scroll.at = self.scroll.to,
            _ => {}
        }
    }
    /// Hides the window: what the right button and the space bar do.
    fn aside(&mut self, w: &mut World) {
        self.stop_skip();
        if std::mem::take(&mut self.auto) {
            return;
        }
        match self.state {
            State::Text => {
                self.write(w, usize::MAX);
                self.go(w, State::Key);
            }
            State::Key => {
                self.hidden = true;
                self.window(w, false);
                self.go(w, State::Hidden);
            }
            State::Hidden => {
                self.hidden = false;
                self.prepare_back(w);
                self.window(w, w.data.on(at::WINDOW_SHOWN));
                self.go(w, State::Key);
            }
            _ => self.hurry(),
        }
    }
    fn prepare_back(&mut self, w: &mut World) {
        // The pictures were described when the screen was made.
        let _ = self.prepare_menu(w);
    }

    // ----- text -----

    fn say(&mut self, w: &mut World, text: &[u8], flags: i32) {
        self.pen.field = Field { at: [0; 2], ..Self::field(w) };
        self.pen.begin(flags);
        let text = expand(&w.data, text, flags & !flag::STRING);
        self.waiting = self.pen.write(&text).into();
        let edge = Edge::of(w.data.byte(at::TEXT_STYLE));
        self.ink = ([self.pen.field.colour, self.pen.field.shade], edge);
    }
    /// Shows more letters. True when the text or the field is at its end.
    fn write(&mut self, w: &mut World, mut count: usize) -> bool {
        let mut letters = vec![];
        let extent = self.pen.field.extent().map(|n| n + 4);
        let mut done = false;
        while count > 0 && !done {
            let Some(glyph) = self.waiting.pop_front() else {
                done = true;
                break;
            };
            match glyph.sign {
                Sign::Page => {
                    self.full = true;
                    self.cursor = glyph.at;
                    done = true;
                }
                Sign::End => {
                    self.cursor = glyph.at;
                    done = true;
                }
                Sign::Ruby(_) => letters.push(glyph),
                Sign::Letter(_) => {
                    letters.push(glyph);
                    count -= 1;
                }
                Sign::Drawing(number) => {
                    // The drawings were described with the text.
                    if let Ok(Some(picture)) = w.files.picture(&format!("extfnt{number:02}.cpb")) {
                        let art = Art { size: [glyph.size; 2], ..Art::picture(&picture) };
                        self.shown.push(art.moved(glyph.at.map(|n| n + 1)));
                    }
                    count -= 1;
                }
            }
        }
        let (colours, edge) = self.ink;
        for art in w.look.draw(&letters, extent, colours, edge) {
            self.shown.push(art.moved([1, 1]));
        }
        self.join();
        w.stage.redraw(TEXT, self.shown.clone());
        done || self.waiting.is_empty()
    }
    /// Letters drawn the same way become one drawing.
    fn join(&mut self) {
        let mut joined: Vec<Art> = vec![];
        for art in self.shown.drain(..) {
            let same = joined.iter_mut().find(|other| {
                ["font", "size", "color"].iter().all(|part| other.paint[part] == art.paint[part])
                    && other.at == art.at
                    && other.paint["kind"] == "glyph_run"
                    && other.paint["glyphs"][0]["style"] == art.paint["glyphs"][0]["style"]
            });
            match (same.and_then(|other| other.paint["glyphs"].as_array_mut()), art.paint["glyphs"].as_array()) {
                (Some(all), Some(more)) => all.extend(more.iter().cloned()),
                _ => joined.push(art),
            }
        }
        self.shown = joined;
    }

    /// Where a voice comes from: the figure that speaks says it.
    fn pan(w: &World, name: &str) -> i32 {
        const SPEAKERS: [&str; 14] =
            ["rio_", "rea_", "mad_", "chi_", "kuo_", "rin_", "hak_", "its_", "yuu_", "ken_", "rob_", "sai_", "etcm", "etcf"];
        let number = name.get(1..3).and_then(|n| n.parse::<usize>().ok());
        let Some(prefix) = number.and_then(|n| SPEAKERS.get(n)) else { return 0 };
        if !w.data.on(at::VOICE_PAN) {
            return 0;
        }
        let who = (0..5).find(|i| {
            let picture = w.data.pictures.name(w.data.int(at::CHARACTERS + 24 * i));
            picture.is_some_and(|name| name.starts_with(prefix))
        });
        let Some(who) = who else { return 0 };
        let x = w.data.int(at::CHARACTERS + 24 * who + 4);
        const STOPS: [(i32, i32); 7] =
            [(0, -2000), (120, -1000), (200, -500), (320, 0), (440, 500), (520, 1000), (639, 2000)];
        if x < 0 {
            return -2000;
        }
        let segment = STOPS.windows(2).find(|pair| x <= pair[1].0);
        segment.map_or(2000, |pair| {
            let ((from, low), (to, high)) = (pair[0], pair[1]);
            low + (high - low) * (x - from) / (to - from)
        })
    }
    fn speak(&mut self, w: &mut World) {
        if !std::mem::take(&mut self.new_voices) {
            return;
        }
        if w.data.on(at::VOICE_ON) && !self.skip {
            for (i, voice) in self.voices.chunks_exact(VOICE_SIZE).enumerate() {
                let name = crate::script::decode(cut(&voice[..48]));
                if name.is_empty() {
                    continue;
                }
                let int = |at: usize| voice[at] != 0;
                let (pan, volume) = (Self::pan(w, &name), w.data.byte(at::VOICE_VOLUMES + i));
                w.sounds.stop(VOICE + i, false);
                w.sounds.play(VOICE + i, true, &name, int(48), pan, volume, int(52));
            }
        }
        let voices = std::mem::replace(&mut self.voices, vec![0; VOICES]);
        w.data.keep_voices(&voices);
    }

    // ----- opening and restoring -----

    fn read(w: &mut World, number: i32) -> Answer<Arc<Script>> {
        let name = w.data.scenarios.name(number).with_context(|| format!("no scenario {number}"))?.to_owned();
        let bytes = w.files.bytes(&name)?.with_context(|| format!("no script {name}"))?;
        log::debug!("AZ System script {name}");
        Ok(Arc::new(Script::open(&bytes, w.config.identity.key()).with_context(|| name)?))
    }
    fn at_text(&self) -> bool {
        self.script.as_ref().and_then(|script| script.record(self.pc).ok()).is_some_and(|record| record.code() == 37)
    }

    fn restore(&mut self, w: &mut World) -> Answer {
        self.load(w)?;
        self.close_choice(w);
        let text = w.with[0] == 1 && self.at_text();
        self.bare = text;
        self.lay(w);
        self.place(w);
        for i in 0..2 {
            match w.data.byte(at::MUSIC + i) {
                0 => w.sounds.stop(MUSIC + i, false),
                track => w.play_track(MUSIC + i, track, true, false),
            }
            let name = w.data.text(at::SOUNDS + 48 * i, 48);
            if name.is_empty() {
                w.sounds.stop(SOUND + i, false);
            } else {
                let (on, volume) = (w.data.on(at::SOUND_ON), w.data.byte(at::SOUND_VOLUME));
                w.sounds.play(SOUND + i, on, &name, true, 0, volume, false);
            }
        }
        let mut lines = w.data.byte(at::TEXTS) as usize;
        if text {
            // The line is said once more, with its voices.
            self.voices = w.data.kept_voices().to_vec();
            w.sounds.stop_voices();
            for i in 0..20 {
                let name = w.data.raw(at::VOICES + 48 * i, 48).to_vec();
                if !name.is_empty() {
                    let voice = &mut self.voices[i * VOICE_SIZE..][..VOICE_SIZE];
                    voice[..48].fill(0);
                    voice[..name.len()].copy_from_slice(&name);
                    voice[48] = 1;
                }
            }
            self.new_voices = self.voices.chunks_exact(VOICE_SIZE).any(|voice| voice[0] != 0);
            w.log.unsay();
            lines = lines.saturating_sub(1);
        } else {
            for i in 0..20 {
                let name = w.data.text(at::VOICES + 48 * i, 48);
                if name.is_empty() {
                    w.sounds.stop(VOICE + i, false);
                } else {
                    let (pan, on) = (Self::pan(w, &name), w.data.on(at::VOICE_ON));
                    let volume = w.data.byte(at::VOICE_VOLUMES + i);
                    w.sounds.play(VOICE + i, on, &name, true, pan, volume, false);
                }
            }
        }
        for i in 0..lines.min(8) {
            let (flags, line) = w.data.line(i);
            self.say(w, &line, flags);
            while !self.write(w, usize::MAX) {}
        }
        self.full = false;
        let caption = w.data.raw(at::CAPTION, 96).to_vec();
        self.caption(w, &caption);
        self.go(w, State::Run);
        w.fade(33, 8);
        Ok(())
    }
    fn caption(&mut self, w: &mut World, text: &[u8]) {
        w.data.set_raw(at::CAPTION, 96, text);
        let own = w.title();
        w.set_title(if text == own { b"" } else { text });
    }

    // ----- choices -----

    fn close_choice(&mut self, w: &mut World) {
        if let Some(choice) = self.choice.take() {
            for id in 0..choice.count {
                w.buttons.remove(&mut w.stage, id);
                w.buttons.free(id);
            }
        }
    }
    /// Asks with buttons of text, some of which may be left out.
    fn ask(&mut self, w: &mut World, record: &Record, items: Vec<(bool, Vec<u8>)>) -> Answer {
        let Some(back) = w.picture("adv_select.cpb")? else {
            return Err(anyhow::anyhow!("no adv_select.cpb").into());
        };
        self.load(w)?;
        let count = items.len() as i32;
        let slot = 280 / (items.iter().filter(|(shown, _)| *shown).count() as i32).max(1);
        let chosen = if w.data.on(at::MARK_CHOICES) { w.data.byte(Self::memory(w, record)) } else { 0 };
        let [width, height] = back.size;
        let mut y = slot / 2 - height / 2 + 50;
        let edge = Edge::of(w.data.byte(at::TEXT_STYLE));
        for (i, (shown, text)) in items.iter().enumerate() {
            if !shown {
                continue;
            }
            const SIZE: i32 = 28;
            let mut letters = vec![];
            let corner = [(width - SIZE * text.len() as i32 / 2) / 2, (height - SIZE) / 2];
            crate::text::spread(&mut letters, text, corner, SIZE, 0, false);
            let face = |colour: i32| {
                let mut art = vec![Art::picture(&back)];
                art.extend(w.look.draw(&letters, back.size, [colour, 0], edge));
                art
            };
            let normal = if chosen >> i & 1 != 0 { 6_946_560 } else { 0xff_ffff };
            let button = Button::made(face(normal), face(14_924_543), back.size, [(CANVAS[0] - width) / 2, y]);
            w.buttons.add(&mut w.stage, i as i32, button);
            w.buttons.cell(i as i32, 0, i);
            y += slot;
        }
        let texts = items.into_iter().map(|(_, text)| text).collect();
        self.begin_choice(w, record, count, texts, false);
        Ok(())
    }
    fn begin_choice(&mut self, w: &mut World, record: &Record, count: i32, texts: Vec<Vec<u8>>, pictures: bool) {
        self.choice = Some(Choice { record: record.clone(), count, texts, pictures, chosen: 0, ready: false });
        self.place(w);
        self.effect(w, Request::new(2, [33, 16, 0, 0]));
        self.go(w, State::Choice);
    }
    /// Where the answers that were given to a question are remembered.
    fn memory(w: &World, record: &Record) -> usize {
        let question = record.int(20).clamp(0, 7) as usize;
        at::CHOICES + 8 * w.data.half(at::SCENARIO).min(999) as usize + question
    }
    fn effect(&self, w: &mut World, request: Request) {
        w.turn(if self.plain(w) { Request::new(1, [0; 4]) } else { request });
    }
    fn tick_choice(&mut self, w: &mut World) {
        let Some(choice) = &mut self.choice else { return };
        if !std::mem::replace(&mut choice.ready, true) {
            for id in 0..choice.count {
                w.enable(id, true);
            }
            w.buttons.unfocus(&mut w.stage);
            return;
        }
        if choice.chosen == 0 {
            return;
        }
        let (chosen, record) = (choice.chosen, choice.record.clone());
        let text = if choice.pictures {
            chosen.to_string().into_bytes()
        } else {
            choice.texts.get(chosen as usize - 1).cloned().unwrap_or_default()
        };
        w.log.add(&w.data, &encode("選択肢"), &text, 0, None);
        self.close_choice(w);
        w.data.set_variable(record.int(16), chosen);
        let memory = Self::memory(w, &record);
        let all = w.data.byte(memory) | 1 << (chosen - 1);
        w.data.set_byte(memory, all);
        self.go(w, State::Run);
    }

    // ----- moving pictures -----

    fn tick_slide(&mut self, w: &mut World, inward: bool) -> Answer {
        if self.slide.next > w.now {
            return Ok(());
        }
        let who = self.slide.who;
        if !self.slide.begun {
            if inward {
                self.load(w)?;
            } else {
                self.prepare_menu(w)?;
            }
            self.bare = true;
            self.empty(w);
            self.place(w);
            if inward {
                w.stage.fade(person(who), 0);
                w.stage.place(person(who), self.slide.at);
            }
            self.slide.begun = true;
        } else if self.slide.step >= 16 || self.plain(w) {
            if !inward {
                self.load(w)?;
            }
            self.bare = true;
            self.place(w);
            self.go(w, State::Run);
        } else {
            let step = self.slide.step as usize;
            let step = if inward { 15 - step } else { step };
            let by = if self.slide.side == 1 { SLIDE[step] } else { -SLIDE[step] };
            self.slide.at[0] += if inward { -by } else { by };
            w.stage.fade(person(who), 255 - PALE[step]);
            w.stage.place(person(who), self.slide.at);
            self.slide.step += 1;
        }
        self.slide.next = w.now + self.slide.interval;
        Ok(())
    }
    fn tick_scroll(&mut self, w: &mut World) -> Answer {
        if self.scroll.next > w.now {
            return Ok(());
        }
        if !self.scroll.begun {
            self.load(w)?;
            self.place(w);
            w.stage.place(BACK, self.scroll.at);
            self.effect(w, Request::new(2, [33, 16, 0, 0]));
            self.scroll.begun = true;
            return Ok(());
        }
        let Scroll { way, step, to, .. } = self.scroll;
        self.scroll.next = w.now + self.scroll.interval;
        let at = &mut self.scroll.at;
        let over = match way {
            0 => {
                at[0] -= step;
                at[0] <= to[0]
            }
            1 => {
                at[0] += step;
                at[0] >= to[0]
            }
            2 => {
                at[1] -= step;
                at[1] <= to[1]
            }
            _ => {
                at[1] += step;
                at[1] >= to[1]
            }
        };
        if over || self.plain(w) {
            self.place(w);
            self.go(w, State::Run);
        } else {
            w.stage.place(BACK, self.scroll.at);
        }
        Ok(())
    }
    /// Starts moving a picture over the screen; an event picture or not.
    fn scroll(&mut self, w: &mut World, record: &Record, event: bool) -> Answer {
        let number = Self::number(w, record.int(16));
        let size = w.numbered(number)?.map(|picture| picture.size);
        let [block, other] = if event { [at::EVENT, at::BACKGROUND] } else { [at::BACKGROUND, at::EVENT] };
        w.data.set_ints(other, &[0; 3]);
        let Some([width, height]) = size else { return Ok(()) };
        let way = record.half(14);
        let far = [CANVAS[0] - width, CANVAS[1] - height];
        let (from, to) = match way {
            0 => ([0, 0], [far[0], 0]),
            1 => ([far[0], 0], [0, 0]),
            2 => ([0, 0], [0, far[1]]),
            _ => ([0, far[1]], [0, 0]),
        };
        let interval = record.int(20).max(0) as u64;
        let step = record.half(12);
        self.scroll = Scroll { way, at: from, to, begun: false, step, next: 0, interval };
        w.data.set_ints(block, &[number, to[0], to[1]]);
        self.go(w, State::Scroll);
        Ok(())
    }
    fn tick_motion(&mut self, w: &mut World) -> Answer {
        let Motion { slot, begun, ends } = self.motion;
        if begun {
            if self.strips[slot].as_ref().is_none_or(|strip| !strip.running) {
                self.go(w, State::Run);
            }
            return Ok(());
        }
        let block = at::ANIMATIONS + 32 * slot;
        if ends {
            if let Some(strip) = &mut self.strips[slot] {
                strip.looping = false;
            }
            w.data.set_int(block + 28, 1);
        } else {
            let [number, x, y, _, height, interval, looping] = w.data.ints(block);
            if let Some(picture) = w.numbered(number)? {
                w.data.picture_seen(number);
                let interval = interval.max(0) as u64;
                let strip = Strip::new(picture, -1, height, interval, looping != 0);
                w.stage.add(moving(slot), [x, y], 770, strip.size, strip.art());
                self.strips[slot] = Some(strip);
            }
            if looping == 1 {
                self.go(w, State::Run);
            }
        }
        self.motion.begun = true;
        Ok(())
    }

    fn tick_turn(&mut self, w: &mut World) -> Answer {
        let Some(turn) = &self.turn else {
            self.go(w, State::Run);
            return Ok(());
        };
        let (kind, record) = (turn.kind, turn.record.clone());
        let mut request = Request::new(kind, turn.values);
        if matches!(kind, 21 | 22) {
            request.picture = w.numbered(record.int(24))?.map(|picture| {
                w.data.picture_seen(record.int(24));
                Art::picture(&picture).json([0; 2], 255)
            });
            request.interval = record.int(28);
            if kind == 21 {
                [request.effect, request.speed, request.rate] = [32, 36, 40].map(|at| record.int(at));
            } else {
                let stride = 4 * record.half(20).max(0) as usize;
                request.rings = (0..record.half(22) as usize)
                    .map(|i| {
                        let [x, y, thick, speed, fade, begin] =
                            std::array::from_fn(|n| record.int(32 + i * stride + 4 * n));
                        Ring { centre: [x, y], thick, speed, fade, begin }
                    })
                    .collect();
            }
        } else if let Some(number) = request.flash_picture() {
            request.picture = w.numbered(number)?.map(|picture| Art::picture(&picture).json([0; 2], 255));
        }
        self.load(w)?;
        if !w.data.on(at::KEEP_TEXT) {
            self.empty(w);
        }
        self.place(w);
        self.turn = None;
        self.effect(w, request);
        self.go(w, State::Run);
        Ok(())
    }

    // ----- operations -----

    /// A picture number, or the variable a negative one names.
    fn number(w: &World, n: i32) -> i32 {
        if n < 0 { w.data.variable(-n) } else { n }
    }
    fn jump(&mut self, to: usize) {
        self.pc = to;
    }
    fn off(&mut self, record: &Record) -> Answer {
        let script = self.script.as_ref().context("no script")?;
        self.pc = script.at_offset(record.int(8) as u32)?;
        Ok(())
    }
    /// Goes to a label of a script; a missing one begins at the top.
    fn label(&mut self, name: &[u8]) {
        let found = self.script.as_ref().and_then(|script| script.label(name));
        if found.is_none() {
            log::warn!("AZ System: no label {}", crate::script::decode(name));
        }
        self.pc = found.unwrap_or(0);
    }

    /// The script is at its end: back to a caller, or to what comes next.
    fn finish(&mut self, w: &mut World) -> Answer {
        let now = w.data.half(at::SCENARIO);
        let depth = w.data.int(at::DEPTH);
        let frame = at::STACK + 8 * (depth - 1).clamp(0, 7) as usize;
        let next = w.data.half(at::RETURN);
        let caller = if depth > 0 { w.data.int(frame) } else { 0 };
        let script = match (caller, next) {
            (0, 0) => None,
            (0, _) if w.data.half(at::FALLBACK) != 0 || w.data.half(at::CALL) != 0 => None,
            (0, next) => Some(Self::read(w, next)?),
            (caller, _) => Some(Self::read(w, caller)?),
        };
        w.data.see_scenario(now);
        if depth > 0 {
            w.data.set_int(at::DEPTH, depth - 1);
            let Some(script) = script else { return self.away(w) };
            self.pc = script.at_offset(w.data.int(frame + 4) as u32)?;
            self.script = Some(script);
            w.data.set_half(at::SCENARIO, caller);
            w.data.set_int(at::RECORD, self.pc as i32);
            return Ok(());
        }
        let ending = w.data.half(at::FALLBACK);
        if ending != 0 {
            w.data.set_half(at::FALLBACK, 0);
            w.data.set_half(at::EPISODE, ending);
            w.leave(5, ending);
            self.state = State::Over;
            return Ok(());
        }
        let call = w.data.half(at::CALL);
        if call != 0 {
            w.data.set_half(at::CALL, 0);
            w.leave(2, call);
            self.state = State::Over;
            return Ok(());
        }
        let Some(script) = script else {
            let episode = w.data.half(at::EPISODE);
            if episode == 0 {
                return self.away(w);
            }
            w.data.set_half(at::EPISODE, 0);
            w.leave(6, episode);
            self.state = State::Over;
            return Ok(());
        };
        self.script = Some(script);
        self.pc = 0;
        w.data.set_half(at::SCENARIO, next);
        w.data.set_int(at::RECORD, 0);
        w.data.set_half(at::RETURN, 0);
        if !w.data.seen_scenario(next) && !(self.skip && !w.data.on(at::SKIP_READ_ONLY)) {
            self.stop_skip();
        }
        Ok(())
    }
    /// Back to where the story was opened from.
    fn away(&mut self, w: &mut World) -> Answer {
        let to = match w.id {
            screen::TALE => screen::TALES,
            screen::EVENT => screen::EVENTS,
            screen::EXTRA_TALE => screen::EXTRA,
            _ => screen::TITLE,
        };
        w.leave(to, 0);
        self.state = State::Over;
        Ok(())
    }

    fn expression(w: &World, record: &Record) -> Answer<i32> {
        // Left and right rank of every token; brackets are 11 and 12.
        const RANKS: [(i32, i32); 13] = [
            (0, 0), (0, 0), (0, 0), (1, 2), (4, 3), (4, 3), (8, 7), (8, 7), (6, 5), (10, 9), (10, 9), (0, 12), (11, 0),
        ];
        let mut values = vec![];
        let mut signs = vec![0usize];
        let mut at = 24;
        loop {
            let token = usize::from(record.byte(at));
            at += 1;
            match token {
                1 | 2 => {
                    let value = record.int(at);
                    at += 4;
                    values.push(if token == 2 { w.data.variable(value) } else { value });
                    continue;
                }
                0 | 4..=12 => {}
                _ => return Err(anyhow::anyhow!("unknown sign {token} in an expression").into()),
            }
            loop {
                let top = *signs.last().context("an expression without a beginning")?;
                if RANKS[top].0 > RANKS[token].1 {
                    signs.pop();
                    if top == 9 {
                        continue;
                    }
                    let right = values.pop().context("an expression without values")?;
                    if top == 10 {
                        values.push(right.wrapping_neg());
                        continue;
                    }
                    let left = values.pop().context("an expression without values")?;
                    values.push(match top {
                        4 => left.wrapping_add(right),
                        5 => left.wrapping_sub(right),
                        6 => left.wrapping_mul(right),
                        7 => left.checked_div(right).unwrap_or(right),
                        8 => left.checked_rem(right).unwrap_or(right),
                        _ => return Err(anyhow::anyhow!("unknown sign {top} in an expression").into()),
                    });
                } else {
                    if RANKS[top].0 < RANKS[token].1 {
                        signs.push(token);
                    } else if top == 11 {
                        signs.pop();
                    }
                    break;
                }
            }
            if token == 0 {
                return Ok(values.pop().unwrap_or(0));
            }
        }
    }

    fn strings(record: &Record, lead: usize) -> Vec<(usize, Vec<u8>)> {
        let mut at = 24;
        (0..record.int(12).clamp(0, 32))
            .map(|_| {
                let text = record.text(at + lead).to_vec();
                let item = (at, text);
                at += lead + item.1.len() + 1;
                item
            })
            .collect()
    }

    /// Runs the operation at the program counter.
    fn run(&mut self, w: &mut World) -> Answer {
        let script = self.script.clone().context("no script")?;
        let here = self.pc;
        let r = script.record(here)?;
        w.data.set_int(at::RECORD, here as i32);
        self.pc = here + 1;
        let done = self.operate(w, &r);
        if matches!(done, Err(Halt::Wait)) {
            self.pc = here;
        }
        done
    }

    fn operate(&mut self, w: &mut World, r: &Record) -> Answer {
        let operand = |w: &World, value: usize, kind: i32| {
            if kind == 1 { w.data.variable(r.int(value)) } else { r.int(value) }
        };
        let (a, b) = (r.int(12), r.int(16));
        match r.code() {
            0 => {
                self.pc -= 1;
                self.finish(w)?;
            }
            1 | 9 | 16 => {}
            2 => self.stop_skip(),
            3 => {
                self.pc -= 1;
                self.finish(w)?;
            }
            4 => self.caption(w, r.text(24)),
            5 => {
                w.data.set_half(at::RETURN, a);
                w.data.set_half(at::FALLBACK, 0);
                w.data.set_half(at::CALL, 0);
            }
            6..=8 => {
                w.data.set_half(at::RETURN, 0);
                match r.code() {
                    6 => w.data.set_half(at::CALL, 0),
                    7 => w.data.set_half(at::CALL, a),
                    _ => w.data.set_half(at::FALLBACK, a),
                }
            }
            10 => {
                if (0..a).any(|i| w.data.flag(r.half(24 + 2 * i as usize)) != 1) {
                    self.off(r)?;
                }
            }
            11 => {
                let (x, y) = (w.data.variable(a), operand(w, 16, r.half(22)));
                let holds = match r.half(20) {
                    1 => x == y,
                    2 => x != y,
                    3 => x <= y,
                    4 => x >= y,
                    5 => x < y,
                    6 => x > y,
                    _ => false,
                };
                if !holds {
                    self.off(r)?;
                }
            }
            12 => self.off(r)?,
            13 => {
                let items = Self::strings(r, 0).into_iter().map(|(_, text)| (true, text)).collect();
                self.ask(w, r, items)?;
            }
            14 => {
                let items: Vec<_> = Self::strings(r, 2)
                    .into_iter()
                    .map(|(at, text)| (w.data.flag(r.half(at)) == 1, text))
                    .collect();
                if items.iter().any(|(shown, _)| *shown) {
                    self.ask(w, r, items)?;
                } else {
                    w.data.set_variable(a, 0);
                }
            }
            15 => {
                let mut buttons = vec![];
                for (at, name) in Self::strings(r, 8) {
                    let name = crate::script::decode(&name);
                    buttons.push(w.button(&name, [r.int(at), r.int(at + 4)])?);
                }
                self.load(w)?;
                for (i, button) in buttons.into_iter().enumerate() {
                    w.buttons.add(&mut w.stage, i as i32, button);
                    w.buttons.cell(i as i32, 0, i);
                }
                self.begin_choice(w, r, a, vec![], true);
            }
            17 => {
                let depth = w.data.int(at::DEPTH);
                if depth < 8 {
                    let script = Self::read(w, a)?;
                    let frame = at::STACK + 8 * depth.max(0) as usize;
                    let back = self.script.as_ref().map_or(0, |script| script.offset(self.pc));
                    w.data.set_ints(frame, &[w.data.half(at::SCENARIO), back as i32]);
                    w.data.set_int(at::DEPTH, depth + 1);
                    self.script = Some(script);
                    self.jump(0);
                    if b == 1 {
                        self.label(r.text(24));
                    }
                    w.data.set_half(at::SCENARIO, a);
                    w.data.set_int(at::RECORD, self.pc as i32);
                }
            }
            18 => {
                if b == 1 {
                    let script = Self::read(w, a)?;
                    for place in [at::RETURN, at::CALL, at::FALLBACK] {
                        w.data.set_half(place, 0);
                    }
                    self.script = Some(script);
                    w.data.set_half(at::SCENARIO, a);
                }
                self.label(r.text(24));
                w.data.set_int(at::RECORD, self.pc as i32);
            }
            19 => {
                if !self.skip {
                    self.until = w.now + a.max(0) as u64;
                    self.go(w, State::Time);
                }
            }
            20 => {
                if !self.skip {
                    (self.until, self.waits_for) = (0, usize::try_from(a).ok().map(|n| n + SOUND));
                    self.go(w, State::Time);
                }
            }
            21 => {
                (self.listens, self.until) = (false, w.now + 500);
                self.go(w, State::Key);
                if a == 0 {
                    w.stage.remove(ICON);
                }
            }
            22 => w.data.set_flag(a, 1),
            23 => w.data.set_flag(a, 0),
            24 => {
                let value = w.random() >> 7 & 1;
                w.data.set_flag(a, value);
            }
            25 => w.data.set_variable(a, operand(w, 16, r.int(20))),
            26..=30 => {
                let (x, y) = (w.data.variable(a), operand(w, 16, r.int(20)));
                let value = match r.code() {
                    26 => Some(x.wrapping_add(y)),
                    27 => Some(x.wrapping_sub(y)),
                    28 => Some(x.wrapping_mul(y)),
                    29 => x.checked_div(y),
                    _ => x.checked_rem(y),
                };
                if let Some(value) = value {
                    w.data.set_variable(a, value);
                }
            }
            31 => {
                let share = i64::from(w.random()) * i64::from(r.int(20)) / 0x8000;
                w.data.set_variable(a, share as i32);
            }
            32 => {
                let value = Self::expression(w, r)?;
                w.data.set_variable(a, value);
            }
            33..=35 => {
                let named = |w: &World, n: i32| w.data.name(n).unwrap_or_default().to_vec();
                let left = named(w, b);
                let right = if r.int(20) >= 0 { named(w, r.int(20)) } else { r.text(24).to_vec() };
                let text = match r.code() {
                    33 => left,
                    34 => [left, right].concat(),
                    _ => {
                        let found = (0..=left.len()).find(|i| left[*i..].starts_with(&right));
                        found.map_or(vec![], |i| left[i..].to_vec())
                    }
                };
                w.data.set_name(a, &text);
            }
            36 => w.data.set_raw(at::SPEAKER, 26, if a == 1 { r.text(24) } else { b"" }),
            37 => self.text(w, r.text(24), a)?,
            38 | 39 => {
                let [x, y, columns, rows, size, pitch] = if r.code() == 38 {
                    [14, 12, 18, 16, 22, 20].map(|at| r.half(at))
                } else {
                    [18, 350, 44, 4, 26, 30]
                };
                w.data.set_ints(at::TEXT_AT, &[x, y]);
                let pitch = if pitch > 0 { pitch } else { size };
                w.data.set_ints(at::LAYOUT, &[0, 0, columns, rows, size, pitch]);
                self.lay(w);
                w.stage.show(TEXT, false);
                w.stage.show(PANEL, w.data.on(at::PANEL));
            }
            40 | 41 => {
                let colours = if r.code() == 40 { [a, b] } else { [0xff_ffff, 0] };
                w.data.set_ints(at::LAYOUT + 24, &colours);
                self.pen.field.colour = colours[0];
                self.panel(w);
            }
            42 | 43 => {
                let sizes = if r.code() == 42 { [a, b] } else { [26, 30] };
                w.data.set_ints(at::LAYOUT + 16, &sizes);
            }
            44 => w.data.set_int(at::SPEED, a),
            45 => {
                let given = b.clamp(0, 4) as usize;
                let values = std::array::from_fn(|i| {
                    if i < given { r.int(24 + 4 * i) } else { w.data.int(at::TRANSITION + 4 * i) }
                });
                self.turn = Some(Turn { kind: a, values, record: r.clone() });
                self.go(w, State::Turn);
            }
            46 => {
                for i in 0..a.clamp(0, 4) as usize {
                    w.data.set_int(at::TRANSITION + 4 * i, r.int(24 + 4 * i));
                }
            }
            47 => w.data.set_byte(at::KEEP_TEXT, a),
            48 => {
                let block = Self::person(a)?;
                let number = Self::number(w, b);
                w.data.set_int(block, number);
                w.data.set_ints(block + 16, &[255, 0]);
            }
            49 => {
                for i in Self::people(a)? {
                    w.data.set_int(at::CHARACTERS + 24 * i, 0);
                }
            }
            50 => {
                let who = r.half(12);
                let block = Self::person(who)?;
                let number = Self::number(w, b);
                if let Some(picture) = w.numbered(number)? {
                    let zoom = w.data.int(block + 20);
                    let [width, height] = picture.size.map(|n| if zoom == 0 { n } else { n * zoom >> 8 });
                    let side = r.half(14);
                    let [x, y] = w.data.ints(block + 4);
                    w.data.set_int(block, number);
                    let start = x - width / 2 + if side == 1 { 150 } else { -150 };
                    self.slide = Slide {
                        side,
                        who: who as usize,
                        at: [start, CANVAS[1] + y - height],
                        interval: r.int(20).max(0) as u64,
                        ..Slide::default()
                    };
                    self.go(w, State::SlideIn);
                }
            }
            51 => {
                let block = Self::person(b)?;
                if w.data.int(block) != 0 {
                    w.data.set_int(block, 0);
                    let corner = w.stage.get(person(b as usize)).map(|layer| layer.at);
                    self.slide = Slide {
                        side: a,
                        who: b as usize,
                        at: corner.unwrap_or_default(),
                        interval: r.int(20).max(0) as u64,
                        ..Slide::default()
                    };
                    self.go(w, State::SlideOut);
                }
            }
            52 | 54 | 56 | 58 | 60 => {
                let block = Self::person(a)?;
                let place = [4, 8, 12, 16, 20][(r.code() as usize - 52) / 2];
                w.data.set_int(block + place, b);
            }
            53 | 55 | 57 | 59 | 61 => {
                for i in Self::people(a)? {
                    let kind = (r.code() as usize - 53) / 2;
                    let value = [CHARACTER_X[i], 0, CHARACTER_ORDER[i], 255, 0][kind];
                    w.data.set_int(at::CHARACTERS + 24 * i + [4, 8, 12, 16, 20][kind], value);
                }
            }
            62 | 65 => {
                let [block, other] =
                    if r.code() == 62 { [at::BACKGROUND, at::EVENT] } else { [at::EVENT, at::BACKGROUND] };
                w.data.set_ints(other, &[0; 3]);
                let number = Self::number(w, a);
                w.data.set_ints(block, &[number, r.half(18), r.half(16)]);
            }
            63 => w.data.set_ints(at::BACKGROUND, &[0; 3]),
            66 => w.data.set_ints(at::EVENT, &[0; 3]),
            64 => self.scroll(w, r, false)?,
            67 => self.scroll(w, r, true)?,
            68 | 71 | 74 => {
                let block = at::FRONTS + 24 * (r.code() as usize - 68) / 3;
                let (x, y) = (operand(w, 12, r.half(22)), operand(w, 16, r.half(20)));
                w.data.set_ints(block + 4, &[x, y]);
            }
            69 | 72 | 75 => {
                let number = Self::number(w, a);
                w.data.set_int(at::FRONTS + 24 * ((r.code() as usize - 69) / 3), number);
            }
            70 | 73 | 76 => w.data.set_int(at::FRONTS + 24 * ((r.code() as usize - 70) / 3), 0),
            77 => w.data.set_byte(at::WINDOW_SHOWN, 1),
            78 => w.data.set_byte(at::WINDOW_SHOWN, 0),
            79 => {
                let slot = Self::slot(a)?;
                let [number, x, y, height] = [24, 28, 32, 36].map(|at| r.int(at));
                if w.data.pictures.name(number).is_some() {
                    self.drop_motion(w, slot);
                    let (interval, looping) = (b, r.int(20));
                    let block = [number, x, y, 0, height, interval, looping, i32::from(looping == 0)];
                    w.data.set_ints(at::ANIMATIONS + 32 * slot, &block);
                    self.motion = Motion { slot, begun: false, ends: false };
                    self.go(w, State::Motion);
                }
            }
            80 => {
                let slot = Self::slot(a)?;
                let block = at::ANIMATIONS + 32 * slot;
                if w.data.int(block + 28) == 1 {
                    self.drop_motion(w, slot);
                } else if w.data.int(block + 24) == 1 {
                    self.motion = Motion { slot, begun: false, ends: true };
                    self.go(w, State::Motion);
                }
            }
            81..=83 => {
                let channel = Self::channel(a, 2)?;
                let looping = r.int(20) == 1;
                match r.code() {
                    83 if !self.skip => {
                        if let Some(name) = w.data.tracks.name(b).map(str::to_owned) {
                            let (on, volume) = (w.data.on(at::MUSIC_ON), w.data.byte(at::MUSIC_VOLUME));
                            w.sounds.cross(channel, on, &name, looping, volume);
                        }
                    }
                    code => w.play_track(channel, b, looping, code == 82 && !self.skip),
                }
                w.data.set_byte(at::MUSIC + channel, if looping { b } else { 0 });
                if (0..51).contains(&b) {
                    w.data.set_byte(at::TRACK_SEEN + b as usize, 1);
                }
            }
            84 | 85 => {
                let channel = Self::channel(a, 2)?;
                w.sounds.stop(channel, r.code() == 85 && !self.skip);
                w.data.set_byte(at::MUSIC + channel, 0);
            }
            86 | 87 => {
                let channel = Self::channel(a, 2)?;
                let looping = r.int(20) == 1;
                w.sounds.stop(SOUND + channel, false);
                if !self.skip || looping || b == 1 {
                    let (on, volume) = (w.data.on(at::SOUND_ON), w.data.byte(at::SOUND_VOLUME));
                    let name = crate::script::decode(r.text(24));
                    w.sounds.play(SOUND + channel, on, &name, looping, 0, volume, r.code() == 87);
                }
                w.data.set_raw(at::SOUNDS + 48 * channel, 48, if looping { r.text(24) } else { b"" });
            }
            88 | 89 => {
                if a == -1 {
                    w.sounds.stop_sounds();
                    (0..2).for_each(|i| w.data.set_raw(at::SOUNDS + 48 * i, 48, b""));
                } else {
                    let channel = Self::channel(a, 2)?;
                    w.sounds.stop(SOUND + channel, r.code() == 89);
                    w.data.set_raw(at::SOUNDS + 48 * channel, 48, b"");
                }
            }
            90 | 91 => {
                let channel = Self::channel(a, 20)?;
                let name = r.text(24);
                if w.files.path(&crate::script::decode(name))?.is_some() {
                    let looping = r.int(20) != 0;
                    let voice = &mut self.voices[channel * VOICE_SIZE..][..VOICE_SIZE];
                    voice.fill(0);
                    let size = name.len().min(47);
                    voice[..size].copy_from_slice(&name[..size]);
                    (voice[48], voice[52]) = (u8::from(looping), u8::from(r.code() == 91));
                    w.data.set_raw(at::VOICES + 48 * channel, 48, if looping { name } else { b"" });
                    self.new_voices = true;
                }
            }
            92 | 93 => {
                if a == -1 {
                    w.sounds.stop_voices();
                    (0..20).for_each(|i| w.data.set_raw(at::VOICES + 48 * i, 48, b""));
                } else {
                    let channel = Self::channel(a, 20)?;
                    w.sounds.stop(VOICE + channel, r.code() == 93);
                    w.data.set_raw(at::VOICES + 48 * channel, 48, b"");
                }
            }
            // Natively this asks the program for a screen it does not have,
            // so the story ends there. No script does it.
            94 => {
                w.data.set_raw(at::MOVIE, 260, r.text(24));
                self.away(w)?;
            }
            code => {
                let bail = || -> anyhow::Result<()> { bail!("unknown ASB operation {code}") };
                bail()?;
            }
        }
        Ok(())
    }
    fn channel(n: i32, count: usize) -> anyhow::Result<usize> {
        usize::try_from(n).ok().filter(|n| *n < count).with_context(|| format!("sound channel {n} does not exist"))
    }
    fn slot(n: i32) -> anyhow::Result<usize> {
        usize::try_from(n).ok().filter(|n| *n < 8).with_context(|| format!("animation {n} does not exist"))
    }
    fn person(n: i32) -> anyhow::Result<usize> {
        let n = usize::try_from(n).ok().filter(|n| *n < 5).with_context(|| format!("figure {n} does not exist"))?;
        Ok(at::CHARACTERS + 24 * n)
    }
    /// One figure, or all of them for number 5.
    fn people(n: i32) -> anyhow::Result<std::ops::Range<usize>> {
        if n == 5 {
            return Ok(0..5);
        }
        Self::person(n)?;
        Ok(n as usize..n as usize + 1)
    }

    fn text(&mut self, w: &mut World, text: &[u8], flags: i32) -> Answer {
        self.prepare_menu(w)?;
        let text = if flags & flag::STRING != 0 { expand(&w.data, text, flag::STRING) } else { text.to_vec() };
        let mut reader = crate::text::Reader(&text);
        while let Some(piece) = reader.piece() {
            if let crate::text::Piece::Drawing(number) = piece {
                w.files.picture(&format!("extfnt{number:02}.cpb"))?;
            }
        }
        if flags & (flag::NEW_LINE | flag::APPEND) == 0 {
            w.data.set_byte(at::TEXTS, 0);
            self.clear = true;
        }
        w.data.add_line(flags, &text);
        self.extra = if flags & flag::NO_WAIT != 0 { 0 } else { w.data.int(at::AUTO_WAIT).max(0) as u64 };
        self.name = speaker(&w.data, w.data.raw(at::SPEAKER, 26));
        if !self.new_voices {
            w.data.keep_voices(&[0; VOICES]);
        }
        w.log.add(&w.data, &self.name, &text, flags, self.new_voices.then_some(&self.voices[..]));
        self.say(w, &text, flags);
        self.after = if flags & flag::NO_WAIT != 0 { State::Run } else { State::Key };
        self.speed = match w.data.int(at::SPEED) {
            0 => w.data.int(at::TEXT_SPEED),
            speed => speed,
        };
        w.data.set_byte(at::WINDOW_SHOWN, 1);
        self.next_letter = 0;
        self.go(w, State::Text);
        Ok(())
    }
    fn tick_text(&mut self, w: &mut World) -> Answer {
        self.speak(w);
        let read = w.data.on(at::FAST_READ_TEXT) && w.data.seen_scenario(w.data.half(at::SCENARIO));
        if self.skip || read || self.speed == -1 {
            self.write(w, usize::MAX);
            self.skip_until = w.now + w.data.int(at::SKIP_WAIT).max(0) as u64;
            self.go(w, if self.full { State::Key } else { self.after });
            return Ok(());
        }
        if self.next_letter == 0 {
            self.next_letter = w.now;
        }
        while self.next_letter <= w.now {
            self.next_letter += self.speed.max(1) as u64;
            if self.write(w, 1) {
                self.go(w, if self.full { State::Key } else { self.after });
                break;
            }
        }
        Ok(())
    }
    /// Whether the automatic mode has waited long enough.
    fn waited(&mut self, w: &World) -> bool {
        if self.listens {
            if w.sounds.speaking() {
                self.until = w.now + 500 + self.extra;
                return false;
            }
            self.listens = false;
        }
        self.until < w.now
    }
}

impl Data {
    fn see_scenario(&mut self, number: i32) {
        if (0..1000).contains(&number) {
            self.set_byte(at::SCENARIO_SEEN + number as usize, 1);
        }
    }
    fn keep_voices(&mut self, voices: &[u8]) {
        for (i, byte) in voices.iter().take(VOICES).enumerate() {
            self.set_byte(at::PENDING + i, i32::from(*byte));
        }
    }
    fn kept_voices(&self) -> Vec<u8> {
        (0..VOICES).map(|i| self.byte(at::PENDING + i) as u8).collect()
    }
    fn line(&self, i: usize) -> (i32, Vec<u8>) {
        let block = at::TEXTS + 1 + 516 * i;
        (self.int(block), self.raw(block + 4, 512).to_vec())
    }
    fn add_line(&mut self, flags: i32, text: &[u8]) {
        let count = self.byte(at::TEXTS) as usize;
        if count < 8 {
            let block = at::TEXTS + 1 + 516 * count;
            self.set_byte(at::TEXTS, count as i32 + 1);
            self.set_int(block, flags);
            self.set_raw(block + 4, 512, text);
        }
    }
}

impl Screen for Adv {
    fn create(&mut self, w: &mut World) -> Answer {
        self.prepare_menu(w)?;
        let icon = w.picture("adv_key_wait.cpb")?;
        self.icon = icon.map(|picture| Strip::new(picture, 24, 24, 100, true));
        w.buttons.grid(32, 32);
        if w.with[0] == 1 {
            w.stage.blacken();
            w.fade(33, 16);
        }
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        let number = w.data.half(at::SCENARIO);
        let script = Self::read(w, number)?;
        self.pc = (w.data.int(at::RECORD).max(0) as usize).min(script.len() - 1);
        self.script = Some(script);
        if w.with[0] == 1 {
            self.state = State::Restore;
            return Ok(());
        }
        self.load(w)?;
        w.data.set_ints(at::LAYOUT, &[0, 0, 44, 4, 26, 30, 0xff_ffff, 0]);
        self.lay(w);
        self.place(w);
        w.fade(33, 16);
        self.state = State::Run;
        Ok(())
    }

    fn tick(&mut self, w: &mut World) -> Answer {
        for slot in 0..8 {
            if let Some(strip) = &mut self.strips[slot]
                && strip.tick(w.now)
            {
                w.stage.redraw(moving(slot), strip.art());
            }
        }
        if self.state == State::Key
            && let Some(icon) = &mut self.icon
            && icon.tick(w.now)
        {
            w.stage.redraw(ICON, icon.art());
        }
        // Operations that show nothing by themselves take no time.
        for _ in 0..4096 {
            if self.state != State::Run {
                break;
            }
            self.run(w)?;
            if w.ask.is_some() || w.turning() || w.sounds.hold > w.now {
                return Ok(());
            }
        }
        match self.state {
            State::Restore => self.restore(w),
            State::Run | State::Hidden | State::Over => Ok(()),
            State::Text => self.tick_text(w),
            State::Choice => {
                self.tick_choice(w);
                Ok(())
            }
            State::Turn => self.tick_turn(w),
            State::Key => {
                if self.skip && self.skip_until < w.now || self.auto && self.waited(w) {
                    self.go(w, State::Run);
                }
                Ok(())
            }
            State::Time => {
                let sounds = self.waits_for.is_some_and(|channel| w.sounds.playing(channel));
                if self.skip || !sounds && self.until < w.now {
                    self.waits_for = None;
                    self.go(w, State::Run);
                }
                Ok(())
            }
            State::SlideIn => self.tick_slide(w, true),
            State::SlideOut => self.tick_slide(w, false),
            State::Scroll => self.tick_scroll(w),
            State::Motion => self.tick_motion(w),
        }
    }

    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        if event != Event::Click {
            return Ok(());
        }
        match id {
            0..=7 => {
                if let Some(choice) = &mut self.choice {
                    choice.chosen = id + 1;
                }
                Ok(())
            }
            17 => self.key(w, key::F2),
            18 => self.key(w, key::F3),
            19 => self.key(w, key::F7),
            20 => self.key(w, key::F8),
            _ => Ok(()),
        }
    }
    fn click(&mut self, w: &mut World) -> Answer {
        if w.ask.is_none() {
            if self.hidden { self.aside(w) } else { self.forward(w) }
        }
        Ok(())
    }
    fn back(&mut self, w: &mut World) -> Answer {
        self.aside(w);
        Ok(())
    }
    fn wheel(&mut self, w: &mut World, turn: i32) -> Answer {
        if turn > 0 {
            if self.wheel <= w.now {
                self.wheel = w.now + 250;
            } else {
                self.wheel = 0;
                match self.state {
                    State::Text => self.forward(w),
                    State::Choice | State::Key => self.key(w, key::F7)?,
                    _ => {}
                }
            }
        }
        Ok(())
    }
    fn key(&mut self, w: &mut World, code: i32) -> Answer {
        match code {
            key::ENTER if w.buttons.focused() => w.buttons.enter(&mut w.stage),
            key::ENTER => self.forward(w),
            key::ESCAPE => w.buttons.unfocus(&mut w.stage),
            key::SPACE if w.buttons.focused() => w.buttons.unfocus(&mut w.stage),
            key::SPACE => self.aside(w),
            key::LEFT => w.buttons.arrow(&mut w.stage, [-1, 0]),
            key::UP => w.buttons.arrow(&mut w.stage, [0, -1]),
            key::RIGHT => w.buttons.arrow(&mut w.stage, [1, 0]),
            key::DOWN => w.buttons.arrow(&mut w.stage, [0, 1]),
            key::CTRL if !self.held => {
                self.toggle_skip(w);
                self.held = true;
            }
            key::F2 if !Self::tale(w) => w.leave(screen::SAVE, 0),
            key::F3 if Self::tale(w) => self.away(w)?,
            key::F3 => w.leave(screen::LOAD, 0),
            key::F5 => self.toggle_skip(w),
            key::F7 if matches!(self.state, State::Text | State::Choice | State::Key) => w.leave(screen::LOG, 0),
            key::F8 => self.toggle_auto(),
            _ => {}
        }
        Ok(())
    }
    fn key_up(&mut self, _: &mut World, code: i32) {
        if code == key::CTRL {
            (self.skip, self.held) = (false, false);
        }
    }
    fn leave(&mut self, w: &mut World) {
        w.sounds.stop_sounds();
        w.sounds.stop_voices();
        if self.state == State::Over {
            w.set_title(b"");
        }
    }
    fn describe(&self) -> Json {
        json!({
            "record": self.pc,
            "state": format!("{:?}", self.state),
            "skip": self.skip,
            "auto": self.auto,
        })
    }
}
