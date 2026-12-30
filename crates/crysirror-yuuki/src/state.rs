// SPDX-License-Identifier: MPL-2.0
use super::*;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Font {
    pub size: u32,
    pub serif: bool,
    pub color: [u8; 4],
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Run {
    pub text: String,
    pub font: Font,
    pub x: f32,
    pub y: f32,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Character {
    pub key: String,
    pub file: String,
    pub rect: [i32; 4],
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Logo,
    Title,
    Read,
    Click,
    Page,
    Choice,
    Delay,
    End,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Panel {
    pub name: String,
    pub bounds: [i32; 4],
    pub image: Option<[i32; 4]>,
}
impl Panel {
    pub fn new(b: &Book, name: &str) -> Result<Self> {
        let w = b
            .windows
            .get(name)
            .with_context(|| format!("unknown window {name}"))?;
        let [l, t, r, d] = w.bounds;
        ensure!(
            0 <= l && l < r && r <= 640 && 0 <= t && t < d && d <= 480,
            "invalid window bounds for {name}"
        );
        Ok(Self {
            name: name.into(),
            bounds: w.bounds,
            image: None,
        })
    }
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct State {
    #[serde(default)]
    pub window: Option<Panel>,
    #[serde(default)]
    pub link_window: Option<Panel>,
    pub revision: String,
    pub node: String,
    pub pc: usize,
    pub offset: usize,
    pub counters: Map<i32>,
    pub rng: u32,
    pub mode: Mode,
    pub remaining: u32,
    pub focus: usize,
    pub bg: String,
    pub fills: Vec<[u8; 4]>,
    pub sprites: Vec<Character>,
    pub runs: Vec<Run>,
    pub font: Font,
    pub x: f32,
    pub y: f32,
    pub height: f32,
    pub tracks: Map<String>,
}
// Reading rectangle initialized at 47D62E (v7) and 487266 (v8).
pub const PAGE: [i32; 4] = [26, 26, 590, 460];
impl State {
    pub fn new(b: &Book) -> Self {
        let logo = !b.logo.is_empty();
        Self {
            window: None,
            link_window: None,
            revision: b.revision.clone(),
            node: b.first.clone(),
            pc: 0,
            offset: 0,
            counters: b
                .counters
                .iter()
                .map(|(k, c)| (k.clone(), c.initial))
                .collect(),
            rng: 1,
            mode: if logo { Mode::Logo } else { Mode::Title },
            remaining: if logo { 1500 } else { 0 },
            focus: 0,
            bg: if logo {
                b.logo.clone()
            } else {
                b.cover.clone()
            },
            fills: vec![],
            sprites: vec![],
            font: b.font,
            x: PAGE[0] as f32,
            y: PAGE[1] as f32,
            height: 0.,
            runs: vec![],
            tracks: Map::new(),
        }
    }
    pub fn bounds(&self) -> [i32; 4] {
        self.window.as_ref().map_or(PAGE, |p| p.bounds)
    }
    pub fn choice_rows(&self, b: &Book) -> Option<view::Rows> {
        if self.mode != Mode::Choice || b.version != 9 {
            return None;
        }
        let [l, t, r, _] = self.link_window.as_ref().map_or(PAGE, |p| p.bounds);
        Some(view::Rows {
            x: l,
            y: t,
            width: r - l,
            step: self.font.size as i32 * 140 / 100,
        })
    }
    pub fn page(&mut self) {
        self.runs.clear();
        self.x = self.bounds()[0] as f32;
        self.y = self.bounds()[1] as f32;
        self.height = 0.;
    }
    pub fn line(&mut self, b: &Book) {
        self.x = self.bounds()[0] as f32;
        let height = self.height.max(self.font.size as f32);
        self.y += if b.version == 9 {
            (height as u32 * 140 / 100) as f32
        } else {
            height * 1.25
        };
        self.height = 0.;
    }
    pub fn enter(&mut self, b: &Book, target: &str) -> Result<()> {
        ensure!(b.nodes.contains_key(target), "unknown link target {target}");
        self.node = target.into();
        self.mode = Mode::Read;
        self.pc = 0;
        self.offset = 0;
        self.focus = 0;
        self.remaining = 0;
        self.page();
        Ok(())
    }
    pub fn start(&mut self, b: &Book) -> Result<()> {
        self.window = None;
        self.link_window = None;
        self.bg.clear();
        self.fills.clear();
        self.sprites.clear();
        self.font = b.font;
        for (name, c) in &b.counters {
            if !c.shared {
                self.counters.insert(name.clone(), c.initial);
            }
        }
        self.enter(b, &b.first)
    }
    pub fn links<'a>(&self, b: &'a Book) -> Vec<&'a work::Link> {
        let node = &b.nodes[&self.node];
        // R.9.7 489004 tests room for the *next* visible link. Hidden
        // choices do not consume rows. Automatic links never use the panel.
        let mut limit = 8;
        if node.mode == 0 && b.version == 9 {
            let [_, top, _, bottom] = self.link_window.as_ref().map_or(PAGE, |p| p.bounds);
            let height = self.font.size as i32;
            let step = height * 140 / 100;
            limit = (1..=8)
                .find(|i| top + i * step + height >= bottom)
                .unwrap_or(8);
        }
        node.links
            .iter()
            .filter(|l| l.enabled(&self.counters))
            .take(limit as usize)
            .collect()
    }
    // YuukiNovelRun R.9.3 VA 480194: menu visits slots 0..7, automatic links 7..0.
    pub fn branch(&mut self, b: &Book) -> Result<()> {
        match b.nodes[&self.node].mode {
            0 => {
                ensure!(!self.links(b).is_empty(), "no selectable link");
                self.mode = Mode::Choice;
                self.focus = 0;
            }
            1 => {
                if let Some(link) = self.links(b).last() {
                    self.enter(b, &link.target)?
                } else {
                    self.mode = Mode::End
                }
            }
            2 => self.mode = Mode::End,
            _ => unreachable!(),
        }
        Ok(())
    }
    pub fn change(
        &mut self,
        b: &Book,
        name: &str,
        add: bool,
        n: i32,
        other: Option<i32>,
    ) -> Result<bool> {
        let c = b
            .counters
            .get(name)
            .with_context(|| format!("unknown counter {name}"))?;
        let v = self
            .counters
            .get_mut(name)
            .context("missing counter state")?;
        let operand = if let Some(t) = other {
            // Delphi System.Random scales the upper half of a 32x32-bit product.
            self.rng = self.rng.wrapping_mul(0x08088405).wrapping_add(1);
            let range = u64::from(t.abs_diff(n)) + 1;
            (i64::from(t.min(n)) + ((range * u64::from(self.rng)) >> 32) as i64) as i32
        } else {
            n
        };
        *v = if add {
            v.wrapping_add(operand)
        } else {
            operand
        }
        .clamp(c.min, c.max);
        Ok(c.shared)
    }
    pub fn validate(&self, b: &Book) -> Result<()> {
        ensure!(
            self.revision == b.revision,
            "bookmark belongs to different project data"
        );
        ensure!(
            (1..=256).contains(&self.font.size)
                && self.runs.iter().all(|r| (1..=256).contains(&r.font.size)),
            "invalid bookmark text"
        );
        for (panel, visible) in [
            (&self.window, true),
            (&self.link_window, self.mode == Mode::Choice),
        ] {
            if let Some(p) = panel {
                ensure!(
                    Panel::new(b, &p.name)?.bounds == p.bounds,
                    "invalid saved window"
                );
                let w = &b.windows[&p.name];
                if let Some([x, y, width, height]) = p.image {
                    ensure!(
                        !w.file.is_empty()
                            && (1..=16384).contains(&width)
                            && (1..=16384).contains(&height)
                            && x == player::origin(640, width, w.horiz)
                            && y == player::origin(480, height, w.vert),
                        "invalid saved window image"
                    );
                } else {
                    ensure!(!visible || w.file.is_empty(), "missing saved window image");
                }
            }
        }
        let node = b.nodes.get(&self.node).context("bookmark node missing")?;
        ensure!(
            self.pc <= node.ops.len()
                && (self.offset == 0
                    || matches!(node.ops.get(self.pc), Some(Op::Text(t)) if self.offset < t.len() && t.is_char_boundary(self.offset))),
            "invalid bookmark PC"
        );
        ensure!(
            self.counters.len() == b.counters.len(),
            "invalid counter count"
        );
        for (name, c) in &b.counters {
            ensure!(
                self.counters
                    .get(name)
                    .is_some_and(|v| (c.min..=c.max).contains(v)),
                "invalid counter {name}"
            )
        }
        ensure!(
            self.mode != Mode::Choice || (node.mode == 0 && self.focus < self.links(b).len()),
            "invalid choice"
        );
        ensure!(
            self.fills.len() <= 64 && self.runs.len() <= 512 && self.sprites.len() <= 64,
            "invalid scene size"
        );
        let valid = |file: &String| b.assets.contains_key(file);
        ensure!(
            (self.bg.is_empty() || valid(&self.bg))
                && self
                    .sprites
                    .iter()
                    .all(|s| valid(&s.file) && s.rect[2..].iter().all(|n| (1..=16384).contains(n))),
            "invalid bookmark images"
        );
        ensure!(
            self.tracks
                .iter()
                .all(|(k, v)| matches!(k.as_str(), "0" | "2") && valid(v)),
            "invalid bookmark audio"
        );
        Ok(())
    }
}
