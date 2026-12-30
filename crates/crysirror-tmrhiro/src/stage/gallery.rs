// SPDX-License-Identifier: MPL-2.0
//! 419BE0, 410E10, 411120 and 411360. Page links are local labels;
//! a replay pushes the script and returns past the entire CA row group.
use super::*;
use crate::playlist::Lists;
use std::collections::BTreeSet;

pub enum Action {
    Label(Vec<u8>),
    Replay(String),
    PlayList,
    Scene(String),
    Music(Vec<u8>),
}
enum Entry {
    Link,
    Images(Vec<String>),
    Replay(String),
    Control(u8),
    Scene(String),
    Music,
    List(usize),
    Track(usize),
}
pub struct Gallery {
    menu: Menu,
    actions: Vec<Entry>,
    hidden: Vec<Rect>,
    captions: Vec<(Rect, String)>,
    last_click: Option<(usize, u64)>,
    plate: Option<String>,
    cancel: Option<Vec<u8>>,
    viewing: Option<(usize, usize)>,
    editor: bool,
    selected: Option<usize>,
    track: Option<usize>,
    list: usize,
    selected_plate: Option<String>,
}
pub(super) fn bounds(b: &[u8]) -> Result<Rect> {
    let v = |i| number(part(b, i, 3)?, 16);
    let (x, y, r, d) = (v(0)?, v(3)?, v(6)?, v(9)?);
    ensure!(
        x >= 0 && y >= 0 && x < r && y < d && r <= 800 && d <= 600,
        "invalid gallery button"
    );
    Ok([x, y, r - x, d - y])
}
impl Gallery {
    fn new(normal: &[u8], hover: &[u8]) -> Result<Self> {
        Ok(Self {
            menu: Menu {
                images: Some((key(normal)?, key(hover)?)),
                panel: None,
                rows: vec![],
                focus: Some(0),
                pointer: None,
                atlas: [800, 600],
            },
            actions: vec![],
            hidden: vec![],
            captions: vec![],
            last_click: None,
            plate: None,
            cancel: None,
            viewing: None,
            editor: false,
            selected: None,
            track: None,
            list: 0,
            selected_plate: None,
        })
    }
    pub fn len(&self) -> usize {
        self.actions.len()
    }
    fn add(&mut self, rect: Rect, caption: String, dest: &[u8], action: Entry) {
        self.menu.rows.push(Row {
            rect,
            caption,
            dest: dest.to_vec(),
            source: None,
        });
        self.actions.push(action);
    }
    pub fn pictures(b: &[u8], seen: &BTreeSet<String>, played: &BTreeSet<String>) -> Result<Self> {
        let [count, mode @ 1..=3, _, _, b',', body @ ..] = b else {
            bail!("unsupported C8 profile")
        };
        let mut parts = body.split(|&c| c == b' ');
        let mut names = parts.next().unwrap().split(|&c| c == b',');
        let mut g = Self::new(names.next().unwrap(), names.next().context("CG highlight")?)?;
        g.plate = Some(key(names.next().context("CG cover")?)?);
        for _ in 0..*count {
            let row = parts.next().context("CG row count")?;
            ensure!(row.get(13) == Some(&b',') && row.len() > 14, "CG operands");
            let data = &row[14..];
            match row[0] {
                1 if *mode == 3 => {
                    key(data)?;
                    g.add(bounds(&row[1..])?, String::new(), data, Entry::Music);
                }
                1 => {
                    let unlocked = if *mode == 2 { played } else { seen };
                    let area = bounds(&row[1..])?;
                    let mut list = vec![];
                    for name in data.split(|&c| c == b',') {
                        let name = key(name)?;
                        if unlocked.contains(&name) {
                            list.push(name);
                        }
                    }
                    if list.is_empty() {
                        g.hidden.push(area);
                    } else if *mode == 2 {
                        g.add(area, String::new(), data, Entry::Scene(list.remove(0)));
                    } else {
                        g.add(area, String::new(), data, Entry::Images(list));
                    }
                }
                2 => g.add(bounds(&row[1..])?, String::new(), data, Entry::Link),
                3 => g.cancel = Some(data.to_vec()),
                _ => bail!("unknown CG action"),
            }
        }
        ensure!(
            parts.next().is_none() && (!g.actions.is_empty() || g.cancel.is_some()),
            "invalid CG page"
        );
        if g.actions.is_empty() {
            g.menu.focus = None;
        }
        Ok(g)
    }
    pub fn scenes(b: &[u8], lines: &[Vec<u8>], seen: &BTreeSet<String>) -> Result<(Self, usize)> {
        let count = usize::try_from(number(part(b, 1, 3)?, 16)?)?;
        // The dispatcher decrements the counter only when it executes CA.
        // A page can have fewer records than advertised. Leave the first
        // non-CA operation for the normal fetch loop (e.g. HSC page 23).
        ensure!(count <= 200, "scene table count");
        let count = lines
            .iter()
            .take(count)
            .take_while(|row| row.first() == Some(&0xca))
            .count();
        let mut names = b.split(|&v| v == b' ').skip(1);
        let mut g = Self::new(
            names.next().context("scene base")?,
            names.next().context("scene focus")?,
        )?;
        g.selected_plate = names.next().map(key).transpose()?;
        for line in &lines[..count] {
            let [0xca, kind, body @ ..] = line.as_slice() else {
                bail!("missing CA row")
            };
            match kind {
                21 | 26 => {
                    let start = if *kind == 21 { 2 } else { 3 };
                    ensure!(body.get(start) == Some(&b' '), "bad scene header");
                    let x = 150 * (i32::from(body[0]) - 20) - 14;
                    let y = 114 + 15 * (i32::from(body[1]) - 20);
                    let mut parts = body[start + 1..].split(|&c| c == b' ');
                    let title = text(parts.next().unwrap())?;
                    let count = if *kind == 21 {
                        1
                    } else {
                        body[2].checked_sub(20).context("bad group size")?
                    };
                    for _ in 0..count {
                        let name = key(parts.next().context("missing scene script")?)?;
                        if seen.contains(&name) {
                            // 411880 emits a non-interactive group heading (type 6).
                            if *kind == 26 {
                                g.captions.push(([x, y, 150, 15], title));
                            } else {
                                g.add([x, y, 150, 15], title, &[], Entry::Replay(name));
                            }
                            break;
                        }
                    }
                }
                22 => {
                    ensure!(
                        body.get(12) == Some(&b' ') && body.len() > 13,
                        "invalid scene link"
                    );
                    g.add(bounds(body)?, String::new(), &body[13..], Entry::Link);
                }
                23 => g.cancel = Some(body.to_vec()),
                24 => {
                    ensure!(body.len() == 13, "playlist control size");
                    let action = body[0].checked_sub(20).context("playlist action")?;
                    ensure!(
                        matches!(action, 1 | 2 | 10..=12),
                        "unknown playlist action {action}"
                    );
                    g.editor = true;
                    g.add(
                        bounds(&body[1..])?,
                        String::new(),
                        &[],
                        Entry::Control(action),
                    );
                }
                25 => {
                    ensure!(body.len() == 27, "playlist grid size");
                    let [n, cols, rows] = [body[0], body[1], body[2]].map(|v| i32::from(v) - 20);
                    ensure!(
                        (1..=10).contains(&n) && cols > 0 && rows > 0 && n <= cols * rows,
                        "invalid playlist grid"
                    );
                    let v = |i: usize| number(part(body, 3 + 3 * i, 3)?, 16);
                    let (w, h) = (v(2)?, v(3)?);
                    g.editor = true;
                    for i in 0..n {
                        let x = v(0)? + i % cols * v(4)? + i / cols * v(6)?;
                        let y = v(1)? + i % cols * v(5)? + i / cols * v(7)?;
                        ensure!(
                            w > 0 && h > 0 && x >= 0 && y >= 0 && x + w <= 800 && y + h <= 600,
                            "playlist grid bounds"
                        );
                        g.add([x, y, w, h], String::new(), &[], Entry::List(i as usize));
                    }
                }
                _ => bail!("unknown scene action {kind}"),
            }
        }
        ensure!(!g.actions.is_empty(), "empty scene page");
        Ok((g, count))
    }
    pub fn tracks(&mut self, lists: &Lists) {
        if !self.editor {
            return;
        }
        self.list = lists.selected;
        while matches!(self.actions.last(), Some(Entry::Track(_))) {
            self.actions.pop();
            self.menu.rows.pop();
        }
        for (i, (title, _)) in lists.current().iter().enumerate() {
            self.add(
                [616, 129 + 15 * i as i32, 150, 15],
                title.clone(),
                &[],
                Entry::Track(i),
            );
        }
        if self.menu.focus.is_some_and(|i| i >= self.actions.len()) {
            self.menu.focus = None;
        }
    }
    pub fn input(&mut self, input: InputFrame, lists: &mut Lists, now: u64) -> Option<Action> {
        let b = input.buttons_pressed;
        let back = b & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0;
        if let Some((index, frame)) = self.viewing {
            if back {
                self.viewing = None;
            } else if b & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE | buttons::RIGHT)
                != 0
                && let Entry::Images(list) = &self.actions[index]
            {
                self.viewing = (frame + 1 < list.len()).then_some((index, frame + 1));
            }
            return None;
        }
        if back {
            return self.cancel.clone().map(Action::Label);
        }
        if self.actions.is_empty() {
            return None;
        }
        let i = self.menu.choose(input)?;
        let double = b & buttons::MOUSE_LEFT != 0
            && self
                .last_click
                .is_some_and(|(j, t)| i == j && now.saturating_sub(t) <= 400);
        self.last_click = (!double && b & buttons::MOUSE_LEFT != 0).then_some((i, now));
        match &self.actions[i] {
            Entry::Music => Some(Action::Music(self.menu.rows[i].dest.clone())),
            Entry::Scene(name) => Some(Action::Scene(name.clone())),
            Entry::Link => Some(Action::Label(self.menu.rows[i].dest.clone())),
            Entry::Replay(name) if !self.editor => Some(Action::Replay(name.clone())),
            Entry::Replay(name) => {
                self.selected = Some(i);
                if double && lists.current().len() < 25 {
                    lists.entries[lists.selected]
                        .push((self.menu.rows[i].caption.clone(), name.clone()));
                    self.tracks(lists);
                }
                None
            }
            Entry::Track(track) => {
                self.track = Some(*track);
                None
            }
            Entry::List(index) => {
                lists.selected = *index;
                self.track = None;
                self.tracks(lists);
                None
            }
            Entry::Control(id) => {
                let list = &mut lists.entries[lists.selected];
                match id {
                    1 | 2 => {
                        let j = self.selected?;
                        let Entry::Replay(name) = &self.actions[j] else {
                            return None;
                        };
                        if *id == 1 {
                            return Some(Action::Replay(name.clone()));
                        }
                        if list.len() < 25 {
                            list.push((self.menu.rows[j].caption.clone(), name.clone()));
                        }
                    }
                    10 => return (!list.is_empty()).then_some(Action::PlayList),
                    11 => {
                        let index = self.track?;
                        list.remove(index);
                        self.track = (!list.is_empty()).then(|| index.min(list.len() - 1));
                    }
                    12 => {
                        list.clear();
                        self.track = None;
                    }
                    _ => unreachable!(),
                }
                self.tracks(lists);
                None
            }
            Entry::Images(_) => {
                self.viewing = Some((i, 0));
                None
            }
        }
    }
}
impl Stage {
    pub fn gallery(&mut self, g: &Gallery) -> Result<()> {
        if let Some((i, j)) = g.viewing
            && let Entry::Images(list) = &g.actions[i]
        {
            self.remove_ui();
            self.image(UI, &list[j], FULL);
            return Ok(());
        }
        self.menu(&g.menu)?;
        if let Some(plate) = &g.plate {
            for (i, &rect) in g.hidden.iter().enumerate() {
                self.image(UI + 2 + i as u32, plate, rect);
            }
        }
        for (i, (r, title)) in g.captions.iter().enumerate() {
            self.label(UI + 600 + i as u32, title, *r, 13);
        }
        for (i, r) in g.menu.rows.iter().enumerate() {
            let selected = match g.actions[i] {
                Entry::List(n) => n == g.list,
                Entry::Track(n) => Some(n) == g.track,
                Entry::Replay(_) => Some(i) == g.selected,
                _ => false,
            };
            if selected && let Some(plate) = &g.selected_plate {
                let [x, y, w, h] = r.rect;
                let id = UI + 300 + i as u32;
                self.image(id, plate, r.rect);
                if let Some(layer) = self.layers.get_mut(&id) {
                    layer["order"] = json!([UI + 1, 1]);
                    layer["uv"] = json!([
                        x as f32 / 800.,
                        y as f32 / 600.,
                        (x + w) as f32 / 800.,
                        (y + h) as f32 / 600.
                    ]);
                }
            }
            if !r.caption.is_empty() {
                self.label(UI + 2 + i as u32, &r.caption, r.rect, 13);
            }
        }
        Ok(())
    }
}
