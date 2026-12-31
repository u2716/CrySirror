// SPDX-License-Identifier: MPL-2.0
//! The third version on the screen: what stands in the room, the text and the
//! controls over it, and the loop around the machine.
use super::{
    cells::Cell,
    controls::{Control, FILLS, Kind},
    film::Films,
    machine::{Board, Machine, Wait},
    more::{FITS, LOOPS, UNBOUND},
    scene::{Looks, SIZE},
};
use crate::{
    files::{Answer, Halt, Image},
    machine::Input,
    model::Object,
    overlay::Overlay,
};
use anyhow::{Context, Result};
use crysirror_core::{
    service::HostServices,
    vm::VmYield,
};
use crysirror_runtime::classic::{
    fonts::{Letter, Style},
    sheet::{Art, Composer, Sheet},
};
use crysirror_tasks::TaskPool;
use serde_json::json;
use std::collections::BTreeMap;

const FACE: &str = "ＭＳ ゴシック";
/// Letters without a size of their own.
const SIZE_OF_LETTERS: i32 = 22;
/// The size of the picture of a save.
const SHOT: [i32; 2] = [160, 95];

/// Lines of a text, broken where they reach the end.
fn lines(machine: &mut Machine, style: Style, text: &str, width: i32) -> Vec<String> {
    let mut out = vec![];
    for own in text.lines() {
        let (mut line, mut used) = (String::new(), 0);
        for c in own.chars() {
            let wide = machine.fonts.advance(FACE, style, c);
            // Some never stand in front of a line.
            if used + wide > width && !"、。，．」』）！？…ー".contains(c) {
                out.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(c);
            used += wide;
        }
        out.push(line);
    }
    out
}

/// A text with the one who says it on a line of its own.
fn said(text: &str) -> String {
    match text.strip_prefix('【').and_then(|own| own.split_once('】')) {
        Some((name, line)) => format!("【{name}】\n{line}"),
        None => text.to_owned(),
    }
}

/// Where the lines that were read are shown.
struct Reading {
    area: [i32; 4],
    /// How wide its bar is, what stays free beside the text, and how high a
    /// line is.
    bar: i32,
    edge: i32,
    row: i32,
}
impl Reading {
    fn of(look: &BTreeMap<i32, Cell>) -> Self {
        let n = |id: i32, other: i32| look.get(&id).map(Cell::number).filter(|n| *n > 0).unwrap_or(other);
        Self { area: [n(11, 120), n(12, 80), n(13, 1040), n(14, 580)], bar: n(29, 0), edge: n(40, 0), row: 48 }
    }
    /// The bar between its two buttons.
    fn track(&self) -> [i32; 4] {
        let [x, y, w, h] = self.area;
        [x + w - self.bar, y + 30, self.bar, h - 60]
    }
}

fn picture(image: &Image, own: &Control, at: [i32; 2], shown: Option<[i32; 4]>) -> Option<Art> {
    let scale = own.scale as f32 / 65536.0;
    let mut art = match shown {
        Some(part) => Art::part(&image.picture, [part[0] - image.at[0], part[1] - image.at[1], part[2], part[3]], at)?,
        None => Art::picture(&image.picture, [at[0] + image.at[0], at[1] + image.at[1]]),
    };
    if scale != 1.0 || own.turn != 0 {
        let turn = own.turn as f32 / 65536.0 * std::f32::consts::TAU;
        art = art.with("transform", json!({"scale_x": scale, "scale_y": scale, "rotate": turn}));
    }
    if own.opacity < 256 {
        art = art.with("opacity", json!((own.opacity * 255 / 256) as u8));
    }
    Some(art)
}

/// A picture around a box: its corners as they are, its sides and what is
/// between them stretched. Without edges of its own it is cut into thirds.
fn framed(image: &Image, edges: Option<[i32; 4]>, [x, y, w, h]: [i32; 4]) -> Vec<Art> {
    let [iw, ih] = image.picture.size;
    let [l, t, r, b] = edges.unwrap_or([iw / 3, ih / 3, iw / 3, ih / 3]);
    let columns = [(0, l, x, l), (l, iw - l - r, x + l, w - l - r), (iw - r, r, x + w - r, r)];
    let rows = [(0, t, y, t), (t, ih - t - b, y + t, h - t - b), (ih - b, b, y + h - b, b)];
    let mut out = vec![];
    for (from_y, high, to_y, tall) in rows {
        for (from_x, wide, to_x, broad) in columns {
            if wide > 0 && high > 0 && tall > 0 && broad > 0
                && let Some(mut art) = Art::part(&image.picture, [from_x, from_y, wide, high], [to_x, to_y])
            {
                art.rect = [to_x, to_y, broad, tall];
                out.push(art);
            }
        }
    }
    out
}
/// A picture inside of a box, moved with its contents. One that goes on
/// without end comes again after itself.
fn inside(image: &Image, at: [i32; 2], board: &Board) -> Vec<Art> {
    let [x, y, w, h] = board.place;
    let (trim, size) = (&board.trim, image.picture.size);
    let mut from: [i32; 2] = std::array::from_fn(|i| at[i] + image.at[i] + trim.scroll[i]);
    let mut times = [1, 1];
    if trim.flags & LOOPS != 0 {
        for i in 0..2 {
            let one = size[i].max(1);
            from[i] = from[i].rem_euclid(one) - one;
            times[i] = ([w, h][i] - from[i]).max(0) / one + 1;
        }
    }
    let mut out = vec![];
    for row in 0..times[1] {
        for column in 0..times[0] {
            let art = Art::picture(&image.picture, [x + from[0] + column * size[0], y + from[1] + row * size[1]]);
            out.extend(if trim.flags & UNBOUND != 0 { Some(art) } else { art.cut(board.place) });
        }
    }
    out
}

impl Machine {
    /// What a box has under its controls.
    fn trim(&mut self, sheet: &mut Sheet, key: &str, board: &mut Board) -> Result<()> {
        if board.trim.flags & FITS != 0
            && let Some(own) = board.trim.pictures.last()
            && let Ok(Some(image)) = self.files.image(&own.1)
        {
            // The box is as large as its picture.
            board.place[2..].copy_from_slice(&image.picture.size);
            if let Some(own) = self.state.boards.get_mut(key) {
                own.place = board.place;
            }
        }
        let board = &*board;
        let frame = board.trim.frame.iter().map(|(key, edges)| (key, Err(*edges)));
        let pictures = board.trim.pictures.iter().map(|(_, key, at)| (key, Ok(*at)));
        for (key, how) in pictures.chain(frame) {
            match self.files.image(key) {
                Ok(Some(image)) => {
                    let arts = match how {
                        Ok(at) => inside(&image, at, board),
                        Err(edges) => framed(&image, edges, board.place),
                    };
                    arts.into_iter().for_each(|art| sheet.draw(art));
                }
                Ok(None) | Err(Halt::Wait) => {}
                Err(Halt::Fail(error)) => return Err(error),
            }
        }
        Ok(())
    }
    /// An area to choose that is only a text. The chosen one lies on a bar.
    fn choice(&mut self, board: &Board, own: &Control) -> Vec<Art> {
        let letters = self.state.more.letters.clone();
        let points = if own.size > 0 { own.size } else { letters.points };
        let style = Style { points, dpi: 72, bold: letters.bold, italic: letters.italic, colour: letters.colour };
        let [x, y] = [board.place[0] + own.shown[0], board.place[1] + own.shown[1]];
        let mut out = vec![];
        if board.controls.focus == Some(own.id) {
            out.push(Art::solid([board.place[0] + own.rect[0], board.place[1] + own.rect[1], own.rect[2], own.rect[3]], [255; 3], 64));
        }
        let signs = self.fonts.letters(FACE, style, &own.text, [x, y + points / 4]);
        let words = self.fonts.draw(FACE, &signs, [0, 0, SIZE[0], SIZE[1]], Some(letters.shadow));
        out.extend(words.map(|art| if own.flags & 2 != 0 { art.with("opacity", json!(128)) } else { art }));
        out
    }
    fn control(&mut self, board: &Board, own: &Control) -> Answer<Option<Art>> {
        let now = self.now;
        let origin = [board.place[0], board.place[1]];
        let at = [origin[0] + own.shown[0], origin[1] + own.shown[1]];
        if own.kind == Kind::Text {
            return Ok(self.words(own, origin, at));
        }
        let state = if own.kind != Kind::Pick {
            0
        } else if own.flags & 2 != 0 {
            3
        } else if board.controls.focus == Some(own.id) {
            if board.controls.pressed { 2 } else { 1 }
        } else {
            0
        };
        let Some(key) = own.pictures[state].object() else { return Ok(None) };
        let mut key = key.clone();
        if let Some(name) = key.strip_prefix("shot:") {
            let fills = own.look & FILLS != 0;
            return self.shot(name, if fills { [origin[0] + own.second[0], origin[1] + own.second[1]] } else { at });
        }
        if own.kind == Kind::Film {
            let object = self.files.object(&key)?;
            let Some(Object::List(all)) = object.as_deref() else { return Ok(None) };
            let mut shots = vec![];
            for shot in all.iter().flatten() {
                if let Some(Object::Shot { time, picture: Some(picture) }) = shot.inner.get() {
                    shots.push((u64::from((*time).max(1)), self.world.key(picture)));
                }
            }
            let whole: u64 = shots.iter().map(|(time, _)| time).sum();
            if whole == 0 {
                return Ok(None);
            }
            let mut left = now.saturating_sub(own.since) % whole;
            for (time, picture) in shots {
                if left < time {
                    key = picture;
                    break;
                }
                left -= time;
            }
        }
        let Some(image) = self.files.image(&key)? else { return Ok(None) };
        if own.look & FILLS != 0 {
            let [x, y, w, h] = own.second;
            let mut art = Art::picture(&image.picture, [0; 2]);
            art.rect = [origin[0] + x, origin[1] + y, w, h];
            return Ok(Some(if own.opacity < 256 { art.with("opacity", json!((own.opacity * 255 / 256) as u8)) } else { art }));
        }
        let part = (own.second[2] > 0 && own.second[3] > 0).then_some(own.second);
        Ok(picture(&image, own, at, part))
    }
    /// A text in its rectangle, or just at its place.
    fn words(&mut self, own: &Control, origin: [i32; 2], at: [i32; 2]) -> Option<Art> {
        let size = if own.size > 0 { own.size } else { SIZE_OF_LETTERS };
        let style = Style { points: size.clamp(8, 200), dpi: 72, colour: super::scene::rgb(own.colours[0]), ..Style::default() };
        let boxed = own.flags & 0x800 != 0 && own.second[2] > 0;
        let [x, y, w] = if boxed { [origin[0] + own.second[0], origin[1] + own.second[1], own.second[2]] } else { [at[0], at[1], SIZE[0]] };
        let text = own.text.replace("\\A", "").replace('\r', "");
        let mut letters = vec![];
        for (i, line) in lines(self, style, &text, w).iter().enumerate() {
            let free = w - self.fonts.width(FACE, style, line);
            let x = x + match own.look & 3 {
                1 if boxed => free / 2,
                2 if boxed => free,
                _ => 0,
            };
            letters.extend(self.fonts.letters(FACE, style, line, [x, y + i as i32 * size * 5 / 4]));
        }
        let art = self.fonts.draw(FACE, &letters, [0, 0, SIZE[0], SIZE[1]], Some([0; 3]))?;
        Some(if own.opacity < 256 { art.with("opacity", json!((own.opacity * 255 / 256) as u8)) } else { art })
    }
    /// The screen of a save, small.
    fn shot(&mut self, name: &str, at: [i32; 2]) -> Answer<Option<Art>> {
        let mut numbers = name.split(':').filter_map(|own| own.parse().ok());
        let (kind, slot) = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
        let view = if kind == 0 { Some(self.view.clone()) } else { self.head(kind, slot).map(|own| own.view.clone()) };
        let Some(mut view) = view else { return Ok(None) };
        view.finish();
        let sheet = view.draw(&mut Looks { files: &mut self.files, films: &mut self.films, clouds: &mut self.clouds, fonts: &mut self.fonts, models: &self.state.more.models }, self.now)?;
        let scale = [SHOT[0] as f32 / SIZE[0] as f32, SHOT[1] as f32 / SIZE[1] as f32];
        Ok(Some(sheet.snapshot(at).with("transform", json!({"scale_x": scale[0], "scale_y": scale[1]}))))
    }
    /// The controls of all boxes, but those of the window only with its text.
    fn controls(&mut self, sheet: &mut Sheet, under: bool) -> Result<()> {
        let now = self.now;
        let mut boards: Vec<(String, Board)> = self.state.boards.iter().filter(|(_, own)| own.seen).map(|(key, own)| (key.clone(), own.clone())).collect();
        for (key, board) in &mut boards {
            if (*key == self.place) != under {
                continue;
            }
            self.trim(sheet, key, board)?;
            for own in board.controls.all.iter().filter(|own| own.visible(now)) {
                let pick = own.kind == Kind::Pick;
                if pick && own.pictures[0].object().is_none() && !own.text.is_empty() && own.size > 0 {
                    self.choice(board, own).into_iter().for_each(|art| sheet.draw(art));
                    continue;
                }
                // The others of the window come with its text.
                if *key == self.window && !pick {
                    continue;
                }
                match self.control(board, own) {
                    Ok(Some(art)) => sheet.draw(art),
                    Ok(None) | Err(Halt::Wait) => {}
                    Err(Halt::Fail(error)) => return Err(error),
                }
            }
        }
        Ok(())
    }
    /// The text at the bottom, with the mark that waits for a key.
    fn text(&mut self, sheet: &mut Sheet) -> Result<()> {
        if self.state.talk.text.is_empty() || !matches!(self.state.wait, Some(Wait::Text)) {
            return Ok(());
        }
        let Some(board) = self.state.boards.get(&self.window).filter(|own| own.seen).cloned() else { return Ok(()) };
        let [x, y, w, h] = board.place;
        let chosen = self.state.more.letters.clone();
        let style = Style { points: chosen.points, dpi: 72, bold: chosen.bold, italic: chosen.italic, colour: chosen.colour };
        let text = self.state.talk.text.clone();
        let text = said(&text);
        let mut left = self.state.talk.shown + usize::from(text.contains('\n'));
        let (mut row, mut end) = (y, [x, y]);
        let mut letters: Vec<Letter> = vec![];
        for line in lines(self, style, &text, w) {
            let shown: String = line.chars().take(left).collect();
            left = left.saturating_sub(line.chars().count());
            letters.extend(self.fonts.letters(FACE, style, &shown, [x, row]));
            if !shown.is_empty() {
                end = [x + self.fonts.width(FACE, style, &shown), row];
            }
            row += chosen.points * 7 / 5;
        }
        if let Some(art) = self.fonts.draw(FACE, &letters, [x - 8, y - 8, w + 48, h + 16], Some(chosen.shadow)) {
            sheet.draw(art);
        }
        if self.state.talk.done.is_some() {
            let now = self.now;
            let board = Board { place: [end[0], end[1], w, h], ..board };
            for own in board.controls.all.iter().filter(|own| own.visible(now) && own.kind != Kind::Pick) {
                if let Ok(Some(art)) = self.control(&board, own) {
                    sheet.draw(art);
                }
            }
        }
        Ok(())
    }
    /// Everything that is on the screen, or nothing while a picture is on its
    /// way.
    fn draw(&mut self) -> Result<Option<Sheet>> {
        let now = self.now;
        let mut looks = Looks { files: &mut self.files, films: &mut self.films, clouds: &mut self.clouds, fonts: &mut self.fonts, models: &self.state.more.models };
        let mut sheet = match self.state.shown.draw(&mut looks, now) {
            Ok(sheet) => sheet,
            Err(Halt::Wait) => return Ok(None),
            Err(Halt::Fail(error)) => return Err(error),
        };
        if let Some(own) = self.change.as_ref().or(self.left.as_ref())
            && let Ok(all) = own.draw(&self.state.shown, &mut looks, now)
        {
            sheet = all;
        }
        self.controls(&mut sheet, true)?;
        for id in &self.state.more.effects {
            let own = self.overlays.entry(*id).or_insert_with(|| Overlay::new(*id, now as u32));
            own.draw(&sheet, now).into_iter().for_each(|art| sheet.draw(art));
        }
        if self.back.is_none() {
            self.text(&mut sheet)?;
        }
        self.controls(&mut sheet, false)?;
        Ok(Some(sheet))
    }
}

pub(crate) struct Player {
    pub machine: Machine,
    pool: TaskPool,
    composer: Composer,
    halted: bool,
    /// Where which of the lines that were read is shown.
    rows: Vec<(i32, usize)>,
}

impl Player {
    pub fn new(machine: Machine, pool: TaskPool) -> Self {
        Self { machine, pool, composer: Composer::default(), halted: false, rows: vec![] }
    }
    /// Texts that were read, with the last one that is to be seen at the bottom.
    fn log(&mut self, sheet: &mut Sheet, back: usize) {
        let machine = &mut self.machine;
        let bounds = Reading::of(&machine.state.look);
        let shown = machine.state.look.get(&10).and_then(|own| own.object()).and_then(|key| machine.state.boards.get(key)).cloned();
        match shown {
            Some(board) => {
                let now = machine.now;
                for own in board.controls.all.iter().filter(|own| own.visible(now)) {
                    if let Ok(Some(art)) = machine.control(&board, own) {
                        sheet.draw(art);
                    }
                }
            }
            None => sheet.draw(Art::solid([0, 0, SIZE[0], SIZE[1]], [0; 3], 200)),
        }
        let style = Style { points: 26, dpi: 72, colour: [255; 3], ..Style::default() };
        let mut look = |n: i32| {
            let key = machine.state.look.get(&n)?.object()?.clone();
            machine.files.image(&key).ok().flatten()
        };
        let [line, bar, up, down, thumb] = [17, 20, 21, 22, 23].map(&mut look);
        let [x, y, w, h] = bounds.area;
        let count = machine.state.log.len();
        let last = count - back.min(count);
        let mut row = y + h;
        let hover = machine.input.at;
        self.rows.clear();
        'all: for i in (0..last).rev() {
            let (text, voice) = machine.state.log[i].clone();
            let text = said(&text);
            for own in lines(machine, style, &text, w - bounds.bar - 2 * bounds.edge).iter().rev() {
                row -= bounds.row;
                if row < y {
                    break 'all;
                }
                self.rows.push((row, i));
                let inside = |[a, b]: [i32; 2]| (x..x + w - bounds.bar).contains(&a) && (row..row + bounds.row).contains(&b);
                if let Some(image) = line.as_ref().filter(|_| voice.is_some() && inside(hover)) {
                    sheet.draw(Art::picture(&image.picture, [x + image.at[0], row + image.at[1]]));
                }
                let letters = machine.fonts.letters(FACE, style, own, [x + bounds.edge, row + (bounds.row - 26) / 2]);
                if let Some(art) = machine.fonts.draw(FACE, &letters, [0, 0, SIZE[0], SIZE[1]], Some([0; 3])) {
                    sheet.draw(art);
                }
            }
        }
        let [left, top, _, high] = bounds.track();
        let past = if count > 1 { (last.max(1) - 1) as f32 / (count - 1) as f32 } else { 1.0 };
        let tall = thumb.as_ref().map_or(0, |own| own.size[1]);
        for (image, at) in [(up, y), (bar, top), (thumb, top + ((high - tall) as f32 * past) as i32), (down, top + high)] {
            if let Some(image) = image {
                sheet.draw(Art::picture(&image.picture, [left + image.at[0], at + image.at[1]]));
            }
        }
    }
    /// Reads back through the texts.
    fn listen(&mut self, input: Input) -> Input {
        let machine = &mut self.machine;
        let Some(back) = &mut machine.back else {
            if (input.wheel > 0 || input.back) && matches!(machine.state.wait, Some(Wait::Text)) {
                machine.look_back();
                return Input { at: input.at, ..Input::default() };
            }
            return input;
        };
        let last = machine.state.log.len().saturating_sub(1);
        if input.press {
            let [x, y] = input.at;
            let bounds = Reading::of(&machine.state.look);
            let [left, top, wide, high] = bounds.track();
            if wide > 0 && (left..left + wide).contains(&x) {
                *back = match y - top {
                    n if n < 0 => (*back + 1).min(last),
                    n if n >= high => back.saturating_sub(1),
                    n => last - (last as i32 * n / high.max(1)) as usize,
                };
                return Input { at: input.at, ..Input::default() };
            }
            let inside = x >= bounds.area[0] && x < left;
            let row = self.rows.iter().find(|(row, _)| inside && (*row..*row + bounds.row).contains(&y));
            if let Some(voice) = row.and_then(|(_, i)| machine.state.log.get(*i)).and_then(|(_, voice)| voice.clone()) {
                machine.sounds.speak(voice, machine.now);
                return Input { at: input.at, ..Input::default() };
            }
        }
        if input.wheel > 0 || input.up || input.back {
            *back = (*back + 1).min(last);
        } else if (input.wheel < 0 || input.down) && *back > 0 {
            *back -= 1;
        } else if input.wheel < 0 || input.press || input.right || input.enter || input.escape {
            machine.look_forward();
        }
        Input { at: input.at, ..Input::default() }
    }

    pub fn tick(&mut self, h: &mut dyn HostServices, input: Input) -> Result<VmYield> {
        if self.halted {
            return Ok(VmYield::Halted);
        }
        self.machine.now = h.now_ms();
        self.machine.files.poll(h)?;
        self.machine.store.poll()?;
        self.machine.input = self.listen(input);
        self.machine.step(h)?;
        self.machine.learn()?;
        let mut films: Films = std::mem::take(&mut self.machine.films);
        films.poll(h, &mut self.machine.files, &self.pool, self.machine.now)?;
        self.machine.films = films;
        let mut clouds = std::mem::take(&mut self.machine.clouds);
        clouds.poll(h, &mut self.machine.files, &self.pool, self.machine.now)?;
        self.machine.clouds = clouds;
        let scene = self.machine.draw()?;
        let mut layers = vec![];
        if let Some(mut sheet) = scene {
            if let Some(back) = self.machine.back {
                self.log(&mut sheet, back);
            }
            layers = self.composer.change(&sheet);
        }
        let client = self.machine.client;
        if !layers.is_empty() {
            let batch = json!({"layers": layers});
            h.submit_engine(client, 1, &serde_json::to_vec(&batch)?).with_context(|| self.machine.position())?;
        }
        let Machine { files, sounds, now, .. } = &mut self.machine;
        files.empty_bin(h)?;
        sounds.update(h, files, *now)?;
        if self.machine.finished {
            self.halted = true;
            self.machine.store.flush()?;
            self.machine.sounds.shutdown(h)?;
            return Ok(VmYield::Halted);
        }
        Ok(VmYield::BudgetExhausted)
    }

    pub fn diagnostics(&self) -> Vec<u8> {
        let own = &self.machine;
        let cell = |own: &Cell| matches!(own, Cell::Object(_));
        json!({
            "position": own.position(),
            "wait": own.state.wait.as_ref().map(|wait| format!("{wait:?}").chars().take(200).collect::<String>()),
            "text": own.state.talk.text,
            "missing": own.missing,
            "chapter": own.state.chapter,
            "bodies": own.state.shown.bodies.len(),
            "pictures": own.state.boards.values().flat_map(|own| &own.controls.all).filter(|own| cell(&own.pictures[0])).count(),
            "back": own.back,
            "halted": self.halted,
        })
        .to_string()
        .into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{Facts, Motion};
    use crysirror_runtime::classic::sheet::Picture;
    use std::sync::Arc;

    fn image(size: [i32; 2]) -> Image {
        let pixels = vec![255; (size[0] * size[1] * 4) as usize].into();
        let picture = Picture { asset: "a".into(), size, opaque: true, pixels, bin: Default::default() };
        let facts = Facts { place: [0.0; 2], anchor: [0.0; 2], scale: 1.0, motion: Motion::Still };
        Image { size, at: [0; 2], picture: Arc::new(picture), facts }
    }

    #[test]
    fn a_frame_keeps_its_corners_and_contents_come_again() {
        let image = image([30, 30]);
        let all = framed(&image, Some([10, 5, 10, 5]), [100, 100, 200, 80]);
        assert_eq!((all.len(), all[0].rect, all[4].rect, all[8].rect), (9, [100, 100, 10, 5], [110, 105, 180, 70], [290, 175, 10, 5]));
        assert_eq!(framed(&image, None, [0, 0, 15, 90]).len(), 6);

        let mut board = Board { place: [10, 10, 60, 30], ..Board::default() };
        board.trim.scroll = [5, 0];
        assert_eq!(inside(&image, [0; 2], &board).iter().map(|art| art.rect).collect::<Vec<_>>(), [[15, 10, 30, 30]]);
        board.trim.flags = LOOPS;
        let seen: i32 = inside(&image, [0; 2], &board).iter().map(|art| art.clip.unwrap_or(art.rect)).map(|own| own[2] * own[3]).sum();
        assert_eq!(seen, 60 * 30);
    }
}
