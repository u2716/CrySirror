//! OMAKE is suspended on a selector until cancel or scene playback.
//! Never publish a borrowed collection image or an audition as story progress.
use super::*;
use crate::{
    collection,
    gallery::{BACK, NEXT, PREV},
    profile::Area,
};
use flow::Picture;
use std::ops::Range;
pub(super) const PAGE: usize = 9;
pub(super) fn range(group: usize) -> Range<usize> {
    let end = spec::GROUP_ENDS[group] as usize;
    let start = if group == 0 {
        0
    } else {
        spec::GROUP_ENDS[group - 1] as usize
    };
    start..end
}
pub(super) fn cells(group: usize, page: usize) -> Vec<Area> {
    let count = (range(group).len() - page * PAGE).min(PAGE) as u32;
    let x = 479 - (count.min(3) - 1) * 165;
    let y = 231 - (count.div_ceil(3) - 1) * 95;
    let mut result = (0..count)
        .map(|id| Area {
            id,
            rect: [x + 330 * (id % 3), y + 190 * (id / 3), 320, 180],
        })
        .collect::<Vec<_>>();
    result.push(Area {
        id: BACK,
        rect: [1182, 624, 88, 91],
    });
    if range(group).len() > PAGE {
        result.push(Area {
            id: PREV,
            rect: [456, 630, 74, 76],
        });
        result.push(Area {
            id: NEXT,
            rect: [695, 630, 74, 76],
        });
    }
    result
}
pub(super) struct Recall {
    pub id: u8,
    selector: Box<Flow>,
    log: backlog::Log,
}
#[derive(Default)]
pub(super) struct Gallery {
    pub areas: [Vec<Area>; 3],
    pictures: Vec<Picture>,
    pub sheets: Vec<String>,
    pub tab: u8,
    pub page: usize,
    pub group: Option<usize>,
    pub sheet: usize,
    pub image: Option<usize>,
    pub first: u8,
    pub playing: Option<u8>,
    pub hover: Option<u32>,
    pub since: u64,
    pub recall: Option<Recall>,
    pub leaving: bool,
    pub returned: bool,
    pub completed: Option<(u8, u32)>,
    pub title_pointer: Option<[i32; 2]>,
    pointer: Option<[i32; 2]>,
    drag: Option<u32>,
    volume_changed: bool,
}
impl Gallery {
    pub fn load(s: &dyn ClientStorage, index: &spec::CgIndex) -> Result<Self> {
        let mut pictures = vec![Picture::default(); 520];
        for (k, &i) in index {
            pictures[i as usize] = Picture {
                path: k[0].clone(),
                overlay: k.get(1).cloned(),
                overlay2: k.get(2).cloned(),
                zoom: 100,
                ..Default::default()
            };
        }
        let mut sheets = vec![];
        for i in 0..spec::GROUP_ENDS.len() {
            let group = range(i);
            let base = pictures[group.start]
                .path
                .strip_prefix("silky/layer/")
                .and_then(|n| n.strip_suffix(".AKB"))
                .context("missing CG group")?;
            let serial = base.strip_prefix("EV").context("invalid CG group")?;
            let number = serial.strip_suffix("_01").unwrap_or(serial);
            ensure!(
                number.len() == 3 && number.bytes().all(|c| c.is_ascii_digit()),
                "invalid CG group"
            );
            let sheet = format!("CG_{base}");
            ensure!(
                profile::dimensions(s, &format!("silky/layer/{sheet}.AKB"))
                    .with_context(|| format!("CG sheet {sheet}"))?
                    == [918, 166 * group.len().div_ceil(3) as u32],
                "wrong CG thumbnail group"
            );
            sheets.push(sheet);
        }
        Ok(Self {
            areas: spec::collection_controls(s)?,
            pictures,
            sheets,
            ..Default::default()
        })
    }
    pub fn summary(&self) -> Value {
        json!({"tab":self.tab,"page":self.page,"group":self.group,"sheet":self.sheet,"image":self.image,
  "first":self.first,"playing":self.playing,"hover":self.hover,"recall":self.recall.as_ref().map(|r|r.id),"completed":self.completed})
    }
    fn reset_focus(&mut self) {
        self.hover = None;
        self.pointer = None;
        self.drag = None;
    }
    fn show(&mut self, tab: u8) {
        self.tab = tab;
        self.playing = None;
        self.first = 0;
        self.group = None;
        self.image = None;
        self.sheet = 0;
        self.reset_focus();
    }
    fn point(&mut self, i: InputFrame, now: u64) {
        let prev = self.hover;
        let controls;
        let areas = if let Some(g) = self.group {
            controls = cells(g, self.sheet);
            &controls
        } else {
            &self.areas[self.tab as usize]
        };
        let mut hit = collection::focus(
            areas,
            &mut self.pointer,
            prev,
            i,
            if self.tab == 2 { 1 } else { 3 },
        );
        let p = i.buttons_pressed;
        if self.tab == 0 && self.group.is_none() && p & buttons::MOUSE_LEFT == 0 {
            match prev {
                Some(6..=8) if p & buttons::DOWN != 0 => hit = Some(0x200 + self.page as u32),
                Some(n @ 0x200..=0x208) if p & buttons::LEFT != 0 => {
                    hit = Some(if n == 0x200 { PREV } else { n - 1 })
                }
                Some(n @ 0x200..=0x208) if p & buttons::RIGHT != 0 => {
                    hit = Some(if n == 0x208 { NEXT } else { n + 1 })
                }
                Some(0x200..=0x208 | PREV | NEXT) if p & buttons::UP != 0 => hit = Some(6),
                _ => {}
            }
        }
        if prev != hit {
            self.since = now;
        }
        self.hover = hit;
    }
    pub(super) fn browse(&mut self, seen: &progress::Bank, forward: bool) {
        let old = self.image.unwrap();
        let next = if forward {
            seen.cg.range((old + 1) as u16..).next()
        } else {
            seen.cg.range(..old as u16).next_back()
        };
        self.image = next.map(|&n| {
            let g = spec::GROUP_ENDS.partition_point(|&end| end <= n);
            self.page = g / PAGE;
            self.group = Some(g);
            self.sheet = (n as usize - range(g).start) / PAGE;
            n as usize
        });
        self.reset_focus();
    }
    pub(super) fn cg(&mut self, seen: &progress::Bank, id: u32) {
        let page = if self.group.is_some() {
            &mut self.sheet
        } else {
            &mut self.page
        };
        let n = self
            .group
            .map_or(spec::GROUP_ENDS.len(), |g| range(g).len())
            .div_ceil(PAGE);
        match id {
            PREV => *page = page.saturating_sub(1),
            NEXT => *page = (*page + 1).min(n - 1),
            0x200..=0x208 if self.group.is_none() => *page = (id - 0x200) as usize,
            0..=8 => {
                let cell = *page * PAGE + id as usize;
                if let Some(g) = self.group {
                    if let Some(i) = range(g).nth(cell)
                        && seen.cg.contains(&(i as u16))
                    {
                        self.image = Some(i);
                        self.reset_focus();
                    }
                } else if cell < spec::GROUP_ENDS.len()
                    && range(cell).any(|i| seen.cg.contains(&(i as u16)))
                {
                    self.group = Some(cell);
                    self.sheet = 0;
                    self.reset_focus();
                }
            }
            _ => {}
        }
    }
}
impl Session {
    pub(super) fn enter_bonus(&mut self, tab: usize) -> Result<()> {
        ensure!(tab < 3, "bad category");
        self.menu = None;
        self.pressed = None;
        self.hover = None;
        self.notice.clear();
        self.gallery.page = 0;
        self.gallery.completed = None;
        self.flow.reply(Some(257 + tab as i32))?;
        self.screen = Screen::Running;
        Ok(())
    }
    pub(super) fn open_collection(&mut self, h: &mut dyn HostServices, tab: u8) -> Result<()> {
        ensure!(tab < 3, "invalid gallery");
        let resume = self.gallery.tab == 2 || self.screen != Screen::Collection;
        self.gallery.show(tab);
        self.screen = Screen::Collection;
        self.flow.previous = None;
        self.collection_background();
        if tab == 2 {
            self.sound.fade_channel(h, self.client, 0, 0)?;
        } else if resume && let Some(track) = self.flow.music.as_deref() {
            self.sound.play_music_member(h, self.client, track)?;
        }
        Ok(())
    }
    fn collection_background(&mut self) {
        let g = &self.gallery;
        self.flow.bg = if let Some(i) = g.image {
            g.pictures[i].clone()
        } else {
            let name = ["CGMODE", "SCENEMODE", "MUSICMODE"][g.tab as usize];
            Picture {
                path: format!("silky/layer/{name}_BG.AKB"),
                zoom: 100,
                ..Default::default()
            }
        };
    }
    fn start_recall(&mut self, h: &mut dyn HostServices, id: u8) -> Result<()> {
        ensure!(
            id < 9 && self.data.progress.scenes & (1 << id) != 0 && self.gallery.recall.is_none(),
            "invalid recall"
        );
        let flow = Flow::recall(
            &self.scripts,
            self.flow.vm.random_seed.context("missing seed")?,
            self.data.settings.movies,
            id,
        )?;
        self.silence(h)?;
        self.gallery.recall = Some(Recall {
            id,
            selector: Box::new(std::mem::replace(&mut self.flow, flow)),
            log: std::mem::take(&mut self.log),
        });
        self.gallery.completed = None;
        self.screen = Screen::Running;
        self.skip = false;
        self.read_only = false;
        self.auto = false;
        self.hidden = false;
        self.notice.clear();
        Ok(())
    }
    pub(super) fn finish_recall(
        &mut self,
        h: &mut dyn HostServices,
        completed: bool,
    ) -> Result<()> {
        self.silence(h)?;
        let r = self.gallery.recall.take().context("missing recall")?;
        self.gallery.completed = completed.then_some((r.id, self.flow.pages));
        self.flow = *r.selector;
        self.log = r.log;
        self.wait = None;
        self.snow = None;
        self.menu = None;
        self.hidden = false;
        self.auto = false;
        self.skip = false;
        self.read_only = false;
        self.restored = false;
        self.pressed = None;
        self.hover = None;
        self.track_clock = None;
        self.notice.clear();
        self.screen = Screen::Running;
        self.open_collection(h, 1)
    }
    pub(super) fn collection_input(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        i: InputFrame,
    ) -> Result<()> {
        let p = i.buttons_pressed;
        let click = p & buttons::MOUSE_LEFT != 0;
        let back = p & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0;
        let seen = &self.data.progress;
        let g = &mut self.gallery;
        if g.image.is_some() {
            if back {
                g.image = None;
                g.reset_focus();
            } else if let Some(forward) = collection::browse(p) {
                g.browse(seen, forward);
            } else {
                return Ok(());
            }
            self.collection_background();
            return Ok(());
        }
        g.point(i, h.now_ms());
        let mut act = if back {
            Some(BACK)
        } else if p & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0 {
            g.hover
        } else {
            None
        };
        if act == Some(BACK) && g.group.is_some() {
            g.group = None;
            g.reset_focus();
            return Ok(());
        }
        if let Some(id @ (BACK | 0xa00..=0xa02)) = act {
            if id == 0xa00 + g.tab as u32 {
                return Ok(());
            }
            let changed = std::mem::take(&mut g.volume_changed);
            if id == BACK {
                if g.tab == 2 {
                    self.sound.fade_channel(h, self.client, 0, 0)?;
                }
                g.playing = None;
                g.leaving = true;
                g.reset_focus();
                self.flow.reply(Some(-1))?;
                self.screen = Screen::Running;
            } else {
                // The three native selectors can switch directly without re-entering
                // MAIN. A scene uses a private scene-selector invocation below.
                self.open_collection(h, (id - 0xa00) as u8)?;
            }
            if changed {
                self.write(h, pool, self.data.clone(), Write::Silent)?;
            }
            return Ok(());
        }
        if p & buttons::WHEEL_UP != 0 {
            act = Some(PREV)
        }
        if p & buttons::WHEEL_DOWN != 0 {
            act = Some(NEXT)
        }
        match g.tab {
            0 => {
                if let Some(id) = act {
                    g.cg(seen, id);
                    if g.image.is_some() {
                        self.collection_background();
                    }
                }
            }
            1 => {
                if let Some(id @ 0..=8) = act
                    && seen.scenes & (1 << id) != 0
                {
                    self.start_recall(h, id as u8)?;
                }
            }
            2 => {
                if i.buttons_down & buttons::MOUSE_LEFT == 0 {
                    g.drag = None
                }
                if click {
                    g.drag = g.hover.filter(|n| matches!(n, 0x102 | 0x200))
                }
                match g.drag.or(act) {
                    Some(PREV) => g.first = g.first.saturating_sub(1),
                    Some(NEXT) => g.first = (g.first + 1).min(15),
                    Some(0x102) => {
                        g.first =
                            ((i.pointer_y.saturating_sub(135).clamp(0, 388) * 15 + 194) / 388) as u8
                    }
                    Some(0x200) if self.data.settings.audible[1] => {
                        let volume = ((i.pointer_x.saturating_sub(475).clamp(0, 452) * 100 + 226)
                            / 452) as u8;
                        g.volume_changed |= volume != self.data.settings.volume[1];
                        self.data.settings.volume[1] = volume;
                    }
                    Some(row @ 0..=7) => {
                        if let Some(track) = collection::track(g.first, row, g.playing, |n| {
                            seen.music & (1 << (n - 1)) != 0
                        }) {
                            if let Some(n) = track {
                                self.sound.play_music_member(
                                    h,
                                    self.client,
                                    &spec::music_member(n)?,
                                )?;
                            } else {
                                self.sound.fade_channel(h, self.client, 0, 0)?;
                            }
                            g.playing = track;
                        }
                    }
                    _ => {}
                }
            }
            _ => bail!("unknown collection tab"),
        }
        Ok(())
    }
}
