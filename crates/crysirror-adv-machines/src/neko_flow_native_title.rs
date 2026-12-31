// SPDX-License-Identifier: MPL-2.0
//! NekoSDK 2007 application scene 4 (not the story's credits scene 4).
//! The compiled menu uses a 9x5 atlas, plus a 2x3 modal confirmation.
use super::*;
#[path = "neko_flow_native_music.rs"]
mod music;
#[path = "neko_flow_native_sections.rs"]
mod sections;

const POSITIONS: [[i32; 2]; 9] = [
    [112, 272],
    [120, 296],
    [128, 320],
    [112, 344],
    [120, 368],
    [128, 392],
    [112, 416],
    [120, 440],
    [128, 464],
];
const ICONS: [[i32; 2]; 5] = [[552, 368], [656, 24], [752, 48], [328, 456], [504, 232]];
const ANSWERS: [[i32; 2]; 2] = [[160, 216], [160, 264]];
const READY: u32 = 30 + 2 * 8 + 10;

#[derive(Clone, Serialize, Deserialize)]
struct Image {
    path: String,
    size: [i32; 2],
}
impl Image {
    fn load(fs: &dyn ClientStorage, name: String) -> Result<Self> {
        let mut path = choice::bmp(name).context("unexpected Neko title image")?;
        if !fs.exists(&VfsPath::new(Mount::Asset, &path)?) {
            path = format!("__neko/{path}");
        }
        let size = crate::neko::size(fs, &path)?;
        let path = ContextState::flow_image(fs, path)?;
        Ok(Self { path, size })
    }
    fn valid(&self) -> bool {
        VfsPath::new(Mount::Asset, &self.path).is_ok()
            && self.size.iter().all(|v| (1..=16384).contains(v))
    }
    fn hit(&self, at: [i32; 2], grid: [i32; 2], f: &InputFrame) -> bool {
        // 422F21 uses signed integer division. 40F0D0 excludes the
        // right and bottom edges; transparent texels are not tested.
        (at[0]..at[0] + self.size[0] / grid[0]).contains(&f.pointer_x)
            && (at[1]..at[1] + self.size[1] / grid[1]).contains(&f.pointer_y)
    }
    fn draw(&self, out: &mut Layers, id: u32, rect: [i32; 4], alpha: u32, cell: Option<[u32; 4]>) {
        if alpha == 0 || rect[2] == 0 || rect[3] == 0 {
            return;
        }
        let mut layer = json!({"id":id,"order":[9000,id],"rect":rect,
            "paint":{"kind":"image","asset":self.path,"tint":[255,255,255,alpha]}});
        if let Some([x, y, n, m]) = cell {
            layer["uv"] = json!([
                x as f32 / n as f32,
                y as f32 / m as f32,
                (x + 1) as f32 / n as f32,
                (y + 1) as f32 / m as f32
            ]);
        }
        out.insert(id, layer);
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Next {
    Start { case: usize, ticks: u32 },
    Scene(u32),
    Quit(u32),
    Intro(u32),
}
#[derive(Clone, Copy, Serialize, Deserialize)]
enum Dialog {
    Closed,
    Opening(u32),
    Waiting,
    Closing(u32),
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Menu {
    images: Vec<Image>,
    sounds: [String; 3],
    unlocked: [bool; 5],
    can_choose: bool,
    expanded: bool,
    age: u32,
    hover: Option<usize>,
    dialog: Dialog,
    answer: Option<usize>,
    next: Option<Next>,
    // A mouse edge can produce hover, accept and music fade in one
    // tick. Deliver each request once before yielding the frame.
    pending: Vec<u8>,
    #[serde(default)]
    sections: sections::Sections,
    #[serde(default)]
    music: music::Music,
}
impl Menu {
    pub(super) fn load(fs: &dyn ClientStorage, pe: &PeData<'_>) -> Result<Self> {
        let at = |va: u32, n: usize| pe.va_slice(u64::from(va), n);
        let value = |va| word(at(va, 4)?, 0);
        // Restrict the compiled layout to its verified factory, vtable,
        // grid dimensions, placement, action switch and transition.
        ensure!(
            value(0x401980 + 4 * 4)? == 0x40174e
                && value(0x405363)? == 0x65e684
                && value(0x65e684)? == 0x6254b0
                && value(0x65e688)? == 0x6268d0
                && value(0x65e68c)? == 0x624f20
                && value(0x62592b)? == 5
                && value(0x625959)? == 9
                && at(0x626b04, 2)? == [0x6a, 30]
                && value(0x626d49)? == 0x626fd0
                && value(0x626fd0)? == 0x626d4d
                && at(0x626d7d, 2)? == [0x6a, 14]
                && at(0x626d8a, 4)? == [0x6a, 120, 0x6a, 1]
                && value(0x619d18)? == 0x619377,
            "unrecognized Neko title menu"
        );
        for (i, [x, y]) in POSITIONS.iter().enumerate() {
            let p = 0x6259a6 + 27 * i as u32;
            ensure!(
                value(p + 2)? == 0x920 + 0x74 * i as u32
                    && value(p + 7)? == *y as u32
                    && value(p + 12)? == *x as u32
                    && at(p + 24, 3)? == [0xff, 0x57, 0x2c],
                "unexpected Neko title placement"
            );
        }
        let literal = |p: u32| -> Result<String> {
            ensure!(at(p, 1)? == [0x68], "missing title literal");
            let b = at(value(p + 1)?, 260)?;
            let end = b
                .iter()
                .position(|&v| v == 0)
                .context("unterminated title literal")?;
            Ok(sjis(&b[..end])?.replace('\\', "/"))
        };
        // 6255A5..6258E8 skip the introduction's blinking prompt.
        let mut images = Vec::new();
        for p in [
            0x6255a5, 0x6255fc, 0x625653, 0x6256aa, 0x625701, 0x625758, 0x6257af, 0x625806,
            0x62585d, 0x6258b4, 0x619377, 0x6193d6,
        ] {
            images.push(Image::load(fs, literal(p)?)?);
        }
        // 636D5C..636E2F: +2DC44 confirm, +2DCBC enter, +2DD34 cancel.
        let sounds = [literal(0x636d5c)?, literal(0x636dad)?, literal(0x636dfe)?];
        let mut music = music::Music::default();
        let menu = Self {
            images,
            sounds,
            unlocked: [false; 5],
            can_choose: false,
            expanded: false,
            age: 0,
            hover: None,
            dialog: Dialog::Closed,
            answer: None,
            next: None,
            pending: vec![],
            sections: sections::Sections::load(fs, &literal, &mut music),
            music,
        };
        ensure!(menu.valid(), "invalid Neko title assets");
        Ok(menu)
    }
    pub(super) fn unlock(&mut self, unlocked: [bool; 5], can_choose: bool) {
        self.unlocked = unlocked;
        self.can_choose = can_choose;
    }
    pub(super) fn valid(&self) -> bool {
        self.music.valid()
            && self.sections.valid()
            && self.images.len() == 12
            && self.images.iter().all(Image::valid)
            && self.images[9].size[0] >= 9
            && self.images[9].size[1] >= 5
            && self.images[11].size[0] >= 2
            && self.images[11].size[1] >= 3
            && self.sounds.iter().all(|s| {
                s.starts_with("sys/")
                    && s.ends_with(".ogg")
                    && VfsPath::new(Mount::Asset, s).is_ok()
            })
            && self.age <= READY
            && (!self.expanded || self.can_choose)
            && self.hover.is_none_or(|v| v < 9)
            && self.answer.is_none_or(|v| v < 2)
            && self.pending.len() <= 5
            && self.pending.iter().all(|v| *v <= 14)
            && match self.dialog {
                Dialog::Opening(t) | Dialog::Closing(t) => t < 10,
                _ => true,
            }
            && match self.next {
                None => true,
                Some(Next::Start { case, ticks }) => matches!(case, 0 | 2) && ticks <= 120,
                Some(Next::Quit(t) | Next::Intro(t)) => t <= 30,
                Some(Next::Scene(n)) => matches!(n, 5 | 7 | 9 | 11 | 12),
            }
    }
    fn enabled(&self, i: usize) -> bool {
        // 624BD0 / 624AD0 toggle the buttons' +6E disabled flags.
        if self.expanded {
            i == 1 || i == 2
        } else {
            i != 1 && i != 2
        }
    }
    fn start(&mut self, case: usize) {
        self.next = Some(Next::Start { case, ticks: 0 });
        self.pending.push(3);
    }
    pub(super) fn start_case(&self) -> Option<usize> {
        match self.next {
            Some(Next::Start { case, ticks: 120 }) => Some(case),
            _ => None,
        }
    }
    pub(super) fn to_intro(&self) -> bool {
        matches!(self.next, Some(Next::Intro(30)))
    }
    pub(super) fn quit(&self) -> bool {
        matches!(self.next, Some(Next::Quit(30)))
    }
    pub(super) fn finish(&mut self) -> Result<Output> {
        if !self.pending.is_empty() {
            let cue = self.pending.remove(0);
            return Ok(match cue {
                // 635DDD..635E61 uses 500 / 1000 of the system SE gain.
                0..=2 => Output::Sound(
                    0x40000 + u32::from(cue),
                    self.sounds[cue as usize].clone(),
                    false,
                    self.sections.effect_level(),
                    0,
                    0,
                ),
                3 => Output::Stop(0, 2000),
                4 => Output::Stop(0, 500),
                5..=10 => self.sections.preview(cue)?,
                11..=14 => self.music_output(cue)?,
                _ => anyhow::bail!("invalid title sound request"),
            });
        }
        if let Some(Next::Scene(n)) = self.next {
            self.sections.open(n)?;
            self.next = None;
        }
        Ok(Output::Frame)
    }
    pub(super) fn tick(&mut self, scene: &mut Scene, f: &InputFrame, keys: u64) -> bool {
        if !self.pending.is_empty() {
            return true;
        }
        if self.music.ended {
            self.music.on_end(&mut self.pending);
            scene.dirty = true;
            return true;
        }
        if let Some(next) = &mut self.next {
            scene.dirty = true;
            match next {
                Next::Start { ticks, .. } => {
                    *ticks = (*ticks + 1).min(120);
                    return *ticks == 120;
                }
                Next::Quit(t) | Next::Intro(t) => {
                    *t = (*t + 1).min(30);
                    return *t == 30;
                }
                Next::Scene(_) => return true,
            }
        }
        if self.age < READY {
            self.age += 1;
            scene.dirty = true;
            return false;
        }
        // Action 0 is mouse-left or Space at pointer; action 1 is
        // mouse-right, Return or Esc (636E9E..636EDF).
        let confirm = keys & (buttons::MOUSE_LEFT | buttons::SPACE) != 0;
        let cancel = keys & (buttons::MOUSE_RIGHT | buttons::ENTER | buttons::ESCAPE) != 0;
        match self.dialog {
            Dialog::Closed if self.sections.active() => {
                self.tick_section(scene, f, confirm, cancel);
            }
            Dialog::Closed => {
                let hit = (0..9)
                    .find(|&i| self.enabled(i) && self.images[9].hit(POSITIONS[i], [9, 5], f));
                if self.hover != hit {
                    self.hover = hit;
                    if hit.is_some() {
                        self.pending.push(1);
                    }
                    scene.dirty = true;
                }
                if self.expanded && cancel {
                    self.pending.push(2);
                    self.expanded = false;
                    self.hover = None;
                } else if confirm && let Some(i) = hit {
                    self.pending.push(0);
                    self.hover = None;
                    match i {
                        0 if self.can_choose => self.expanded = true,
                        0 | 1 => self.start(0),
                        2 => self.start(2),
                        3..=7 => self.next = Some(Next::Scene([5, 7, 9, 11, 12][i - 3])),
                        _ => self.dialog = Dialog::Opening(0),
                    }
                }
            }
            Dialog::Opening(t) => {
                scene.dirty = true;
                self.dialog = if t == 9 {
                    Dialog::Waiting
                } else {
                    Dialog::Opening(t + 1)
                };
            }
            Dialog::Closing(t) => {
                scene.dirty = true;
                self.dialog = if t == 9 {
                    self.sections.return_title = false;
                    Dialog::Closed
                } else {
                    Dialog::Closing(t + 1)
                };
            }
            Dialog::Waiting => {
                let hit = (0..2).find(|&i| self.images[11].hit(ANSWERS[i], [2, 3], f));
                if self.answer != hit {
                    self.answer = hit;
                    if hit.is_some() {
                        self.pending.push(1);
                    }
                    scene.dirty = true;
                }
                if cancel || (hit == Some(1) && confirm) {
                    self.pending.push(2);
                    self.answer = None;
                    self.dialog = Dialog::Closing(0);
                } else if hit == Some(0) && confirm {
                    if self.sections.return_title {
                        self.pending.push(0);
                        self.answer = None;
                        self.dialog = Dialog::Closed;
                        // 62EB3B, 635AC5, 62C06A clear the stack and replace
                        // the active section with scene 3 over 30 ticks.
                        self.next = Some(Next::Intro(0));
                        return true;
                    }
                    self.pending.extend([0, 4]);
                    self.next = Some(Next::Quit(0));
                }
            }
        }
        scene.dirty |= !self.pending.is_empty();
        !self.pending.is_empty()
    }
}

// 420A00 + 420A90. A negative duration uses destination plus the
// squared remaining time. The native counter truncates after adding.
fn ease(start: i32, end: i32, t: u32, n: u32) -> i32 {
    (end * (n * n) as i32 + (start - end) * (n - t.min(n)).pow(2) as i32) / (n * n) as i32
}

impl Menu {
    pub(super) fn draw(&self, out: &mut Layers, canvas: [u32; 2]) {
        out.clear();
        let image = |out: &mut Layers, i: usize, x: i32, y: i32, alpha: u32| {
            let im = &self.images[i];
            im.draw(
                out,
                92700 + i as u32,
                [x, y, im.size[0], im.size[1]],
                alpha,
                None,
            );
        };
        out.insert(
            92699,
            json!({"id":92699,"order":[9000,92699],"rect":[0,0,canvas[0],canvas[1]],
            "paint":{"kind":"solid","color":[0,0,0,255]}}),
        );
        if self.sections.active() {
            self.sections.draw(out, &self.music);
        } else {
            image(out, 0, 0, 0, 255);
            for (i, [x, y]) in ICONS.iter().copied().enumerate() {
                if self.unlocked[i] {
                    image(out, i + 1, x, y, 255);
                }
            }
            image(out, 6, 112, 24, 255);
            image(out, 7, 0, 568, 255);
            // 62517C: two independent 10-bit quadratic counters, not a
            // uniform zoom. 625227 replaces the matrix once both complete.
            let panel = &self.images[8];
            let [w, h] = panel.size;
            if self.age < 30 {
                let size = |d: i32, n| d * ease(0, 1024, self.age, n) / 1024;
                panel.draw(
                    out,
                    92708,
                    [24, 48, size(w, 15), size(h, 30)],
                    255 * self.age / 30,
                    None,
                );
                return;
            }
            image(out, 8, 24, 48, 255);
            let atlas = &self.images[9];
            for (i, [x, y]) in POSITIONS.iter().copied().enumerate() {
                // 626BCA..626CC5: every other tick, ten ticks per button.
                let t = self.age.saturating_sub(30 + i as u32 * 2).min(10);
                let row = if !self.enabled(i) {
                    4
                } else if (i == 0
                    && (self.expanded || matches!(self.next, Some(Next::Start { .. }))))
                    || (i == 8 && matches!(self.dialog, Dialog::Opening(0..=5)))
                {
                    2
                } else {
                    u32::from(self.hover == Some(i))
                };
                atlas.draw(
                    out,
                    92710 + i as u32,
                    [
                        x + ease(-20, 0, t, 10),
                        y,
                        atlas.size[0] / 9,
                        atlas.size[1] / 5,
                    ],
                    255 * t / 10,
                    Some([i as u32, row, 9, 5]),
                );
            }
        }
        // 404422 supplies the 100/255 black veil. Both controls and
        // their backing plate slide vertically together (617FA3).
        if !matches!(self.dialog, Dialog::Closed) {
            let (dy, alpha) = match self.dialog {
                Dialog::Opening(t) => (ease(-100, 0, t, 10), 255 * t / 10),
                Dialog::Closing(t) => ((t * t) as i32, 255 - 255 * t / 10),
                _ => (0, 255),
            };
            out.insert(
                92720,
                json!({"id":92720,"order":[9000,92720],"rect":[0,0,canvas[0],canvas[1]],
                "paint":{"kind":"solid","color":[0,0,0,alpha*100/255]}}),
            );
            let panel = self.sections.dialog_plate().unwrap_or(&self.images[10]);
            panel.draw(
                out,
                92721,
                [96, 80 + dy, panel.size[0], panel.size[1]],
                alpha,
                None,
            );
            let atlas = &self.images[11];
            for (i, [x, y]) in ANSWERS.iter().copied().enumerate() {
                let row = if (i == 0 && matches!(self.next, Some(Next::Quit(_))))
                    || (i == 1 && matches!(self.dialog, Dialog::Closing(0..=5)))
                {
                    2
                } else {
                    u32::from(self.answer == Some(i))
                };
                atlas.draw(
                    out,
                    92722 + i as u32,
                    [x, y + dy, atlas.size[0] / 2, atlas.size[1] / 3],
                    alpha,
                    Some([i as u32, row, 2, 3]),
                );
            }
        }
        match self.next {
            Some(Next::Start { ticks, .. }) => blackout(out, canvas, ticks, 120),
            Some(Next::Quit(t) | Next::Intro(t)) => blackout(out, canvas, t, 30),
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "neko_flow_native_title_tests.rs"]
pub(super) mod tests;
