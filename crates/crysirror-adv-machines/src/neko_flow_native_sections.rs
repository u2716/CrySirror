// SPDX-License-Identifier: MPL-2.0
//! 2007 application screens from the title. Only fresh profiles are
//! handled: the native save records and CG/replay histories are separate
//! from the title's chapter clear flags.
use super::*;
#[path = "neko_flow_native_config.rs"]
mod config;

#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Sections {
    pages: BTreeMap<u32, std::result::Result<Page, String>>,
    view: Option<View>,
    pub(super) return_title: bool,
    #[serde(default)]
    settings: config::Settings,
    #[serde(default)]
    backup: config::Settings,
    #[serde(default)]
    samples: [String; 3],
    #[serde(default)]
    audition: [bool; 3],
}

#[derive(Clone, Serialize, Deserialize)]
struct Page {
    images: Vec<Image>,
    groups: [Vec<u32>; 5],
}
#[derive(Clone, Serialize, Deserialize, Default)]
struct View {
    id: u32,
    group: usize,
    page: usize,
    hover: Option<usize>,
    ticks: u32,
    leaving: bool,
}

const LOAD: &[u32] = &[0x62d7f7, 0x62d84f, 0x62da34, 0x62dc94, 0x62dbe8, 0x62dd44];
const CG: &[u32] = &[
    0x6335d2, 0x63362d, 0x6337fb, 0x6339b0, 0x633a09, 0x633a7c, 0x633aef,
];
const REPLAY: &[u32] = &[0x62a452, 0x62a4ad, 0x62a681, 0x62a83b, 0x62a894, 0x62a907];
// 627330 draws the numbered list even when no item is playable.
// 6281C3 disables transport controls 0..6 for a fresh profile.
const MUSIC: &[u32] = &[
    0x627d23, 0x627d7e, 0x627f51, 0x6282fd, 0x628356, 0x628445, 0x628250, 0x6283c9,
];
const LISTS: [u32; 5] = [0x62a075, 0x62a0a5, 0x62a0db, 0x62a108, 0x62a132];
// 62EE94, 635C58, 62C1EC. Last two columns open modal types 3 and 2.
const TABS: [u32; 8] = [6, 5, 7, 9, 11, 12, 3, 2];

fn lines(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines()
        .map(|s| {
            s.split("//")
                .next()
                .unwrap_or_default()
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
}
// 416C3E, 414320: one entry per #p block, one variant per data row.
fn gallery(text: &str) -> Result<[Vec<u32>; 5]> {
    let mut result: [Vec<u32>; 5] = Default::default();
    let mut current: Option<usize> = None;
    for row in lines(text) {
        match row[0] {
            "#p" => {
                ensure!(current.is_none(), "nested CG block");
                let i: usize = row.get(1).context("missing CG group")?.parse()?;
                result.get_mut(i).context("invalid CG group")?.push(0);
                current = Some(i);
            }
            "##" => current = None,
            _ => {
                if let Some(i) = current {
                    *result[i].last_mut().context("missing CG block")? += 1;
                }
            }
        }
    }
    ensure!(current.is_none(), "unfinished CG block");
    Ok(result)
}

impl Sections {
    pub(super) fn load(
        fs: &dyn ClientStorage,
        literal: &impl Fn(u32) -> Result<String>,
        music: &mut music::Music,
    ) -> Self {
        let config = |p| -> Result<String> {
            let name = literal(p)?;
            let b = read(fs, &name).or_else(|_| read(fs, &format!("__neko/{name}")))?;
            sjis(&b)
        };
        let mut build = |id, addresses: &[u32]| -> Result<Page> {
            let mut groups: [Vec<u32>; 5] = Default::default();
            match id {
                5 => {
                    // 62D734: save01..save126. Never read from the installed game's save directory.
                    for i in 1..=126 {
                        ensure!(
                            !fs.exists(&VfsPath::new(
                                Mount::Save,
                                &format!("save/save{i:02}.sav")
                            )?),
                            "native occupied save slot {i} not supported"
                        );
                    }
                }
                7 => groups = gallery(&config(0x416c3e)?)?,
                9 => {
                    for (group, p) in groups.iter_mut().zip(LISTS) {
                        // 62A1CB provides up to 15 fields, 49E015 also accepts shorter rows.
                        for row in lines(&config(p)?) {
                            ensure!(row.len() >= 4, "invalid replay listing row");
                            group.push(1);
                        }
                    }
                }
                11 => {
                    ensure!(
                        !fs.exists(&VfsPath::new(Mount::Save, "save/cfg.sav")?),
                        "native music unlock history is not supported"
                    );
                    // 41710E: one record per row of sound_view.ini.
                    let names: Vec<_> = lines(&config(0x4170ac)?)
                        .map(|row| row[0].replace('\\', "/"))
                        .collect();
                    let tracks = names.len();
                    ensure!(
                        names.iter().all(|s| VfsPath::new(Mount::Asset, s).is_ok()),
                        "invalid music paths"
                    );
                    ensure!(tracks <= 50, "music table exceeds native image bank");
                    groups[0] = vec![1; tracks];
                    music.tracks = names;
                    music.available = vec![false; tracks];
                    music.title = literal(0x627c25)?;
                }
                12 => {
                    ensure!(
                        !fs.exists(&VfsPath::new(Mount::Save, "save/cfg.sav")?),
                        "import of native cfg.sav is not supported"
                    );
                }
                _ => anyhow::bail!("unsupported section {id}"),
            }
            let mut images = vec![Image::load(fs, literal(0x6194d3)?)?];
            for &p in addresses {
                images.push(Image::load(fs, literal(p)?)?);
            }
            Ok(Page { images, groups })
        };
        let pages = [
            (5, LOAD),
            (7, CG),
            (9, REPLAY),
            (11, MUSIC),
            (12, config::ASSETS),
        ]
        .into_iter()
        .map(|(id, a)| (id, build(id, a).map_err(|e| format!("{e:#}"))))
        .collect();
        let samples = config::SAMPLES.map(|addr| literal(addr).unwrap_or_default());
        Self {
            samples,
            pages,
            ..Self::default()
        }
    }
    fn page(&self, id: u32) -> Option<&Page> {
        self.pages.get(&id)?.as_ref().ok()
    }
    pub(super) fn music_level(&self) -> i32 {
        self.settings.preview_level(0)
    }
    pub(super) fn effect_level(&self) -> i32 {
        self.settings.effect_level()
    }
    pub(super) fn preview(&self, cue: u8) -> Result<Output> {
        let index = usize::from((cue - 5) % 3);
        let bus = [256, 768, 512][index] + 20;
        if cue >= 8 {
            return Ok(Output::Stop(bus, 0));
        }
        let name = &self.samples[index];
        ensure!(
            name.to_ascii_lowercase()
                .starts_with(["bgm/", "se/", "voice/"][index]),
            "invalid preview asset"
        );
        VfsPath::new(Mount::Asset, name)?;
        Ok(Output::Sound(
            bus,
            name.clone(),
            false,
            self.settings.preview_level(index),
            0,
            0,
        ))
    }
    pub(super) fn active(&self) -> bool {
        self.view.is_some()
    }
    pub(super) fn dialog_plate(&self) -> Option<&Image> {
        if !self.return_title {
            return None;
        }
        self.page(self.view.as_ref()?.id)?.images.first()
    }
    pub(super) fn valid(&self) -> bool {
        self.settings.valid()
            && self.backup.valid()
            && self.pages.iter().all(|(&id, p)| {
                matches!(id, 5 | 7 | 9 | 11 | 12)
                    && p.as_ref().map_or(true, |page| {
                        page.images.len()
                            == (match id {
                                7 => 8,
                                11 => 9,
                                12 => 11,
                                _ => 7,
                            })
                            && page.images.iter().all(Image::valid)
                    })
            })
            && self.view.as_ref().is_none_or(|v| {
                self.page(v.id).is_some()
                    && v.group < 5
                    && v.page < (if v.id == 5 { 7 } else { 2 })
                    && v.ticks <= 15
                    && (v.id != 11
                        || (v.group == 0
                            && v.page == 0
                            && self.page(11).is_some_and(|p| p.groups[0].len() <= 50)))
                    && v.hover.is_none_or(|h| {
                        h < match v.id {
                            12 => 61,
                            11 => 66,
                            _ => 16,
                        }
                    })
            })
            && (!self.return_title || self.active())
    }
    pub(super) fn open(&mut self, id: u32) -> Result<()> {
        self.pages
            .get(&id)
            .with_context(|| format!("unsupported Neko application scene {id}"))?
            .as_ref()
            .map_err(|e| anyhow::anyhow!("Neko scene {id}: {e}"))?;
        if id == 12 {
            self.backup = self.settings.clone();
        }
        self.view = Some(View {
            id,
            ..View::default()
        });
        Ok(())
    }
    pub(super) fn back(&mut self) {
        self.return_title = false;
        if let Some(v) = self.view.as_mut() {
            v.leaving = true;
            v.hover = None;
            v.ticks = 0;
        }
    }
}

impl View {
    fn row(&self, i: usize, p: &Page, music: &music::Music) -> u32 {
        match i {
            0 => 4, // title push has no active play scene to save
            1..=7 if TABS[i] == self.id => 2,
            8..=14 if self.id == 11 => music.row(i, self.hover),
            8..=12 if self.id == 12 => 4,
            13..=15 if self.id == 12 => u32::from(self.hover == Some(i)),
            8..=14 if self.id == 5 && self.page == i - 8 => 2,
            8..=12 if self.id != 5 && self.group == i - 8 => 2,
            13 | 14 if self.id != 5 => {
                let n = p.groups[self.group].len();
                // 633030 and 62A370 differ at exactly 24.
                if n < 24 || (self.id == 7 && n == 24) {
                    4
                } else if self.page == i - 13 {
                    2
                } else {
                    u32::from(self.hover == Some(i))
                }
            }
            _ => u32::from(self.hover == Some(i)),
        }
    }
}
fn at(i: usize) -> [i32; 2] {
    [20 + (i % 8) as i32 * 96, 4 + (i / 8) as i32 * 24]
}
impl Menu {
    pub(super) fn tick_section(
        &mut self,
        scene: &mut Scene,
        f: &InputFrame,
        confirm: bool,
        cancel: bool,
    ) {
        let Some(v) = self.sections.view.as_mut() else {
            return;
        };
        // 626DF5, 62EDD0, 62BA7A, 63548C: push/replace/pop, kind 1 for 15 ticks.
        if v.ticks < 15 {
            v.ticks += 1;
            scene.dirty = true;
            if v.ticks == 15 && v.leaving {
                self.sections.view = None;
            }
            return;
        }
        let Some(Ok(p)) = self.sections.pages.get(&v.id) else {
            return;
        };
        let settings = &mut self.sections.settings;
        let hit = (0..16)
            .find(|&i| {
                (v.row(i, p, &self.music) < 2
                    || (v.id == 11 && matches!(i, 13 | 14) && v.row(i, p, &self.music) == 2))
                    && p.images[2 + i / 8].hit(
                        at(i),
                        if v.id == 12 && i >= 8 { [3, 5] } else { [8, 5] },
                        f,
                    )
            })
            .or_else(|| {
                if v.id != 11 {
                    return None;
                }
                self.music
                    .available
                    .iter()
                    .enumerate()
                    .position(|(i, &heard)| {
                        heard
                            && self.music.current != Some(i)
                            && p.images[5].hit(
                                [48 + 120 * (i % 6) as i32, 104 + 112 * (i / 6) as i32],
                                [1, 3],
                                f,
                            )
                    })
                    .map(|i| 16 + i)
            })
            .or_else(|| if v.id == 12 { settings.hit(p, f) } else { None });
        if v.id == 12
            && !cancel
            && (confirm || f.buttons_down & (buttons::MOUSE_LEFT | buttons::SPACE) != 0)
        {
            scene.dirty |= settings.slide(p, f);
        }
        if hit != v.hover {
            scene.dirty = true;
            v.hover = hit;
            if hit.is_some() {
                self.pending.push(1);
            }
        }
        if v.id == 11 && (cancel || (confirm && matches!(hit, Some(1..=7 | 15)))) {
            self.music.leave(&mut self.pending);
        }
        if v.id == 12 && (cancel || (confirm && matches!(hit, Some(1..=7 | 14 | 15)))) {
            for (i, playing) in self.sections.audition.iter_mut().enumerate() {
                if std::mem::take(playing) {
                    self.pending.push(8 + i as u8);
                }
            }
        }
        if cancel || (confirm && hit == Some(15) && v.id != 12) {
            self.pending.push(2);
            self.sections.back();
        } else if confirm && let Some(i) = hit {
            self.pending.push(0);
            v.hover = None;
            match i {
                1..=5 => self.next = Some(Next::Scene(TABS[i])),
                6 | 7 => {
                    self.sections.return_title = i == 6;
                    self.dialog = Dialog::Opening(0);
                }
                8.. if v.id == 11 => self.music.click(i, &mut self.pending),
                13 if v.id == 12 => *settings = Default::default(),
                14 if v.id == 12 => {
                    *settings = self.sections.backup.clone();
                    self.pending.pop();
                    self.pending.push(2);
                    self.sections.back();
                }
                15 if v.id == 12 => self.sections.back(),
                42..=44 if v.id == 12 => {
                    let index = i - 42;
                    let playing = &mut self.sections.audition[index];
                    self.pending
                        .push((if *playing { 8 } else { 5 }) + index as u8);
                    *playing = !*playing;
                }
                16.. if v.id == 12 => settings.click(i),
                8..=14 if v.id == 5 => v.page = i - 8,
                8..=12 => {
                    v.group = i - 8;
                    v.page = 0;
                }
                13 | 14 => v.page = i - 13,
                _ => unreachable!(),
            }
        }
    }
}

impl Sections {
    pub(super) fn draw(&self, out: &mut Layers, music: &music::Music) {
        let Some(v) = &self.view else {
            return;
        };
        let Some(p) = self.page(v.id) else {
            return;
        };
        let alpha = 255 * (if v.leaving { 15 - v.ticks } else { v.ticks }) / 15;
        let mut tile = |id: u32, image: usize, [x, y]: [i32; 2], cell: Option<[u32; 4]>| {
            let im = &p.images[image];
            let [_, _, nx, ny] = cell.unwrap_or([0, 0, 1, 1]);
            im.draw(
                out,
                92000 + id,
                [x, y, im.size[0] / nx as i32, im.size[1] / ny as i32],
                alpha,
                cell,
            );
        };
        tile(0, 1, [0, 0], None);
        for i in 0..16 {
            if v.id == 12 && i >= 8 {
                if i >= 13 {
                    tile(
                        i as u32 + 1,
                        3,
                        at(i),
                        Some([(i - 13) as u32, v.row(i, p, music), 3, 5]),
                    );
                }
                continue;
            }
            tile(
                i as u32 + 1,
                2 + i / 8,
                at(i),
                Some([(i % 8) as u32, v.row(i, p, music), 8, 5]),
            );
        }
        if v.id == 12 {
            self.settings.draw(p, v.hover, self.audition, out, alpha);
            return;
        }
        // 62CDBD, 6342E0, 629A60: empty thumbnail, frame and
        // zero-padded slot number. Empty records never enter hit testing.
        let n = match v.id {
            5 => 18,
            11 => p.groups[0].len(),
            _ => 24,
        };
        for i in 0..n {
            let index = v.page * n + i;
            if v.id != 5 && index >= p.groups[v.group].len() {
                break;
            }
            let x = 48 + (i % 6) as i32 * 120;
            let y = 104 + (i / 6) as i32 * 112;
            let id = 20 + i as u32 * 10;
            let mut row = 0;
            if v.id == 11 && music.available.get(index) == Some(&true) {
                tile(id, 7, [x + 3, y + 19], Some([index as u32, 0, n as u32, 1]));
                row = if music.current == Some(index) {
                    2
                } else {
                    u32::from(v.hover == Some(16 + index))
                };
                if row == 2 && music.playing {
                    tile(580, 8, [144, 556], Some([index as u32, 0, n as u32, 1]));
                }
            } else {
                tile(id, 4, [x + 3, y + 19], None);
            }
            tile(id + 1, 5, [x, y], Some([0, row, 1, 3]));
            for (j, d) in [100, 10, 1].into_iter().enumerate() {
                tile(
                    id + 2 + j as u32,
                    6,
                    [x + 11 + 10 * j as i32, y + 8],
                    Some([((index + 1) / d % 10) as u32, 0, 10, 1]),
                );
            }
            if v.id == 7 {
                let total = p.groups[v.group][index];
                for (j, digit) in [
                    None,
                    Some(0),
                    Some(10),
                    (total >= 10).then_some(total / 10 % 10),
                    Some(total % 10),
                ]
                .into_iter()
                .enumerate()
                {
                    if let Some(d) = digit {
                        tile(
                            id + 5 + j as u32,
                            7,
                            [x + 65 + 7 * j as i32, y + 8],
                            Some([d, 0, 11, 1]),
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn make(id: u32) -> Menu {
        let mut m = super::super::tests::fixture();
        m.age = READY;
        for k in [5, 7, 9] {
            let mut images = Vec::new();
            for (j, size) in [
                [200, 100],
                [800, 600],
                [768, 120],
                [768, 120],
                [106, 70],
                [112, 300],
                [100, 12],
                [77, 12],
            ]
            .into_iter()
            .enumerate()
            {
                if k != 7 && j == 7 {
                    break;
                }
                images.push(Image {
                    path: format!("obj/{k}-{j}.bmp"),
                    size,
                });
            }
            let groups = [vec![3; 24], vec![4; 25], vec![], vec![], vec![]];
            m.sections.pages.insert(k, Ok(Page { images, groups }));
        }
        m.sections.open(id).unwrap();
        m
    }
    fn frame(m: &Menu) -> Layers {
        let mut out = Layers::new();
        m.draw(&mut out, [800, 600]);
        out
    }
    fn tick(m: &mut Menu, x: i32, y: i32, keys: u64) -> Vec<Output> {
        let mut events = vec![];
        let f = InputFrame {
            pointer_x: x,
            pointer_y: y,
            ..Default::default()
        };
        if m.tick(&mut Scene::default(), &f, keys) {
            loop {
                let ev = m.finish().unwrap();
                if matches!(ev, Output::Frame) {
                    break;
                }
                events.push(ev);
            }
        }
        events
    }
    fn transition(m: &mut Menu) {
        for _ in 0..15 {
            assert!(tick(m, 597, 32, buttons::MOUSE_LEFT).is_empty());
        }
    }
    #[test]
    fn empty_load_pages_preserve_numbers_no_click_through_back() {
        let mut m = make(5);
        m.sections.view = None;
        tick(&mut m, 112, 344, buttons::MOUSE_LEFT);
        transition(&mut m);
        assert!(m.valid());
        let out = frame(&m);
        assert_eq!(out[&92020]["rect"], json!([51, 123, 106, 70]));
        assert_eq!(out[&92024]["uv"][0], json!(0.1_f32));
        assert!(!out.contains_key(&92200));
        assert!(tick(&mut m, 52, 124, buttons::MOUSE_LEFT).is_empty());
        assert!(tick(&mut m, 21, 5, buttons::MOUSE_LEFT).is_empty());
        assert_eq!(tick(&mut m, 597, 32, buttons::SPACE).len(), 2);
        let mut m: Menu = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
        let out = frame(&m);
        for (j, d) in [0.1_f32, 0.2, 0.6].into_iter().enumerate() {
            assert_eq!(out[&(92192 + j as u32)]["uv"][0], json!(d));
        }
        assert!(
            matches!(tick(&mut m,0,0,buttons::ESCAPE).as_slice(),[Output::Sound(_,s,..)] if s=="sys/back.ogg")
        );
        transition(&mut m);
        assert!(frame(&m).contains_key(&92710));
    }
    #[test]
    fn tab_replacement_gallery_counts_and_replay_page_boundary() {
        let groups =
            gallery("//header\n#p 1 a b\n1 a b //x\n2 c d\n##\n#p,1,c,d\n1 a b\n##").unwrap();
        assert_eq!(groups[1], [2, 1]);
        assert!(gallery("#p 5 a b\n##").is_err());
        let mut m = make(7);
        transition(&mut m);
        assert!(tick(&mut m, 597, 32, buttons::MOUSE_LEFT).is_empty());
        tick(&mut m, 117, 32, buttons::MOUSE_LEFT);
        tick(&mut m, 597, 32, buttons::MOUSE_LEFT);
        let out = frame(&m);
        assert_eq!(out[&92024]["uv"][0], json!(0.5_f32));
        assert_eq!(out[&92029]["uv"][0], json!(4.0_f32 / 11.0));
        assert!(!out.contains_key(&92030));
        tick(&mut m, 309, 5, buttons::MOUSE_LEFT);
        transition(&mut m);
        assert_eq!(frame(&m)[&92000]["paint"]["asset"], "obj/9-1.bmp");
        assert_eq!(tick(&mut m, 597, 32, buttons::MOUSE_LEFT).len(), 2);
        assert!(!frame(&m).contains_key(&92020));
        tick(&mut m, 693, 32, buttons::MOUSE_LEFT);
        transition(&mut m);
        assert!(!m.sections.active());
    }

    #[test]
    fn return_confirmation_reloads_intro_instead_of_popping() {
        let mut m = make(5);
        transition(&mut m);
        tick(&mut m, 597, 5, buttons::MOUSE_LEFT);
        for _ in 0..10 {
            assert!(tick(&mut m, 160, 216, buttons::MOUSE_LEFT).is_empty());
        }
        assert_eq!(frame(&m)[&92721]["paint"]["asset"], "obj/5-0.bmp");
        assert!(tick(&mut m, 693, 32, buttons::MOUSE_LEFT).is_empty());
        tick(&mut m, 160, 216, buttons::MOUSE_LEFT);
        for _ in 0..29 {
            assert!(!m.to_intro());
            tick(&mut m, 0, 0, 0);
        }
        assert!(!m.to_intro());
        tick(&mut m, 0, 0, 0);
        assert!(m.to_intro() && !m.quit());
    }

    #[test]
    #[ignore = "requires the local 2007 player"]
    fn mounted_section_tabs_and_image_operands() -> Result<()> {
        let exe = std::fs::read(std::env::var("NEKO_PLAYER_2007")?)?;
        let pe = PeData::parse(&exe)?;
        for table in [0x62ee94, 0x635c58, 0x62c1ec] {
            let block = pe.va_slice(table, 32)?;
            for (i, id) in TABS.into_iter().enumerate() {
                let addr = word(block, i * 4)?;
                assert_eq!(pe.va_slice(u64::from(addr), 2)?, [0x6a, id as u8]);
            }
        }
        for p in LOAD
            .iter()
            .chain(CG)
            .chain(REPLAY)
            .chain(MUSIC)
            .chain(config::ASSETS)
        {
            let push = pe.va_slice(u64::from(*p), 5)?;
            assert_eq!(push[0], 0x68);
            assert_eq!(pe.va_slice(u64::from(word(push, 1)?), 3)?, b"obj");
        }
        Ok(())
    }

    fn with_settings() -> Menu {
        let mut m = make(5);
        let sizes = [
            [240, 120],
            [800, 600],
            [768, 120],
            [288, 120],
            [900, 72],
            [80, 72],
            [40, 72],
            [180, 72],
            [1170, 72],
            [100, 24],
            [90, 12],
        ];
        let images = sizes
            .into_iter()
            .enumerate()
            .map(|(i, size)| Image {
                size,
                path: format!("obj/settings-{i}.bmp"),
            })
            .collect();
        m.sections.pages.insert(
            12,
            Ok(Page {
                images,
                groups: Default::default(),
            }),
        );
        m.sections.samples = [
            "bgm/test.ogg".into(),
            "se/test.ogg".into(),
            "voice/test.ogg".into(),
        ];
        let mut music = m.sections.page(5).unwrap().clone();
        music.groups[0] = vec![1; 7];
        music.images.push(Image {
            path: "obj/tracks.bmp".into(),
            size: [742, 70],
        });
        music.images.push(Image {
            path: "obj/songs.bmp".into(),
            size: [700, 18],
        });
        m.music.tracks = (0..7).map(|i| format!("bgm/{i}.ogg")).collect();
        m.music.available = vec![false; 7];
        m.music.title = "bgm/title.ogg".into();
        m.sections.pages.insert(11, Ok(music));
        m.sections.open(12).unwrap();
        transition(&mut m);
        assert!(m.valid());
        m
    }

    #[test]
    fn settings_drag_step_clamp_and_rollback() {
        let mut m = with_settings();
        let out = frame(&m);
        assert_eq!(out[&92065]["rect"], json!([589, 174, 80, 24]));
        assert_eq!(out[&92066]["rect"], json!([589, 242, 100, 24]));
        assert_eq!(out[&92015]["rect"], json!([596, 28, 96, 24]));
        assert_eq!(out[&92070]["rect"], json!([738, 550, 9, 12]));
        let mut scene = Scene::default();
        assert!(!m.tick(
            &mut scene,
            &InputFrame {
                pointer_x: 634,
                pointer_y: 242,
                buttons_down: buttons::MOUSE_LEFT,
                ..Default::default()
            },
            0
        ));
        assert!(scene.dirty);
        let out = frame(&m);
        assert_eq!(out[&92066]["rect"], json!([589, 242, 50, 24]));
        assert_eq!(out[&92066]["uv"][2], json!(0.5_f32));
        assert!(matches!(
            tick(&mut m, 548, 242, buttons::MOUSE_LEFT).last(),
            Some(Output::Sound(_, _, false, 20, 0, 0))
        ));
        for _ in 0..5 {
            tick(&mut m, 548, 242, buttons::MOUSE_LEFT);
        }
        assert!(!frame(&m).contains_key(&92066));
        assert_eq!(m.sections.effect_level(), 0);
        let mut m: Menu = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
        assert!(m.valid());
        assert!(
            matches!(tick(&mut m,597,30,buttons::MOUSE_LEFT).last(),Some(Output::Sound(_,s,false,50,0,0)) if s=="sys/back.ogg")
        );
        transition(&mut m);
        assert!(!m.sections.active());
        assert_eq!(m.sections.effect_level(), 50);
    }

    #[test]
    fn settings_accept_reset_radio_and_voice_rows() {
        let mut m = with_settings();
        tick(&mut m, 71, 242, buttons::MOUSE_LEFT);
        let latched = json!(2.0_f32 / 3.0);
        assert_eq!(frame(&m)[&92018]["uv"][1], latched);
        assert_eq!(frame(&m)[&92019]["uv"][1], latched);
        assert_eq!(frame(&m)[&92049]["uv"][1], latched);
        tick(&mut m, 547, 379, buttons::MOUSE_LEFT);
        assert_eq!(frame(&m)[&92049]["uv"][1], json!(0.0_f32));
        tick(&mut m, 549, 244, buttons::MOUSE_LEFT);
        tick(&mut m, 693, 29, buttons::MOUSE_LEFT);
        transition(&mut m);
        assert_eq!(m.sections.effect_level(), 45);
        tick(&mut m, 120, 440, buttons::MOUSE_LEFT);
        transition(&mut m);
        assert_eq!(frame(&m)[&92066]["rect"][2], 90);
        tick(&mut m, 501, 29, buttons::MOUSE_LEFT);
        assert_eq!(frame(&m)[&92049]["uv"][1], latched);
        assert_eq!(m.sections.effect_level(), 50);
        tick(&mut m, 0, 0, buttons::ESCAPE);
        transition(&mut m);
        assert_eq!(m.sections.effect_level(), 50);
    }
    #[test]
    fn preview_uses_independent_slot_twenty_and_cleans_up_on_tab_change() {
        let mut m = with_settings();
        for (i, (channel, gain)) in [(276, 80), (788, 100), (532, 80)].into_iter().enumerate() {
            let outputs = tick(&mut m, 696, 151 + 68 * i as i32, buttons::MOUSE_LEFT);
            assert!(
                matches!(outputs.last(),Some(Output::Sound(c,name,false,g,0,0)) if *c==channel && *g==gain && name==&m.sections.samples[i])
            );
        }
        let outputs = tick(&mut m, 405, 5, buttons::MOUSE_LEFT);
        assert!(matches!(
            &outputs[1..4],
            [
                Output::Stop(276, 0),
                Output::Stop(788, 0),
                Output::Stop(532, 0)
            ]
        ));
        transition(&mut m);
        let out = frame(&m);
        assert_eq!(out[&92080]["rect"], json!([51, 235, 106, 70]));
        assert!(!out.contains_key(&92090));
        assert!(tick(&mut m, 120, 30, buttons::MOUSE_LEFT).is_empty());
        assert!(tick(&mut m, 52, 125, buttons::MOUSE_LEFT).is_empty());
        tick(&mut m, 693, 30, buttons::MOUSE_LEFT);
        transition(&mut m);
        assert!(!m.sections.active());
    }

    #[test]
    fn sound_history_skips_unheard_tracks_pause_and_auto_advance() {
        let mut m = with_settings();
        m.heard("bgm/1.ogg");
        m.heard("bgm/4.ogg");
        m.heard("BGM/2.ogg");
        tick(&mut m, 405, 5, buttons::MOUSE_LEFT);
        transition(&mut m);
        let out = frame(&m);
        assert_eq!(out[&92030]["paint"]["asset"], "obj/tracks.bmp");
        assert_eq!(out[&92040]["paint"]["asset"], "obj/5-4.bmp");
        assert!(tick(&mut m, 289, 105, buttons::MOUSE_LEFT).is_empty());
        assert!(
            matches!(tick(&mut m,169,105,buttons::MOUSE_LEFT).last(),Some(Output::Sound(0,name,false,80,0,0)) if name=="bgm/1.ogg")
        );
        assert!(m.music_active());
        assert_eq!(frame(&m)[&92580]["rect"], json!([144, 556, 100, 18]));
        assert!(matches!(
            tick(&mut m, 213, 29, buttons::MOUSE_LEFT).last(),
            Some(Output::NekoMusicPause(true))
        ));
        assert!(!m.music_active());
        assert!(matches!(
            tick(&mut m, 117, 29, buttons::MOUSE_LEFT).last(),
            Some(Output::NekoMusicPause(false))
        ));
        tick(&mut m, 597, 29, buttons::MOUSE_LEFT);
        m.music_ended();
        assert!(
            matches!(tick(&mut m,0,0,0).as_slice(),[Output::Sound(0,name,false,80,0,0)] if name=="bgm/4.ogg")
        );
        assert!(
            matches!(tick(&mut m,21,29,buttons::MOUSE_LEFT).last(),Some(Output::Sound(0,name,false,80,0,0)) if name=="bgm/1.ogg")
        );
        assert!(matches!(
            tick(&mut m, 309, 29, buttons::MOUSE_LEFT).last(),
            Some(Output::Stop(0, 0))
        ));
        assert!(!m.music_active());
        assert!(
            matches!(tick(&mut m,0,0,buttons::ESCAPE).first(),Some(Output::Sound(0,name,true,16,0,1000)) if name=="bgm/title.ogg")
        );
        assert!(m.valid());
    }
}
