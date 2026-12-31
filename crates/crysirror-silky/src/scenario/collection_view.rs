//! Native controls are cut from the installed UI atlases. The collection,
//! modal variant sheet and full image have separate hit and layer sets.
use super::{
    bonus::{Gallery, PAGE, cells, range},
    *,
};
use crate::gallery::{BACK, NEXT, PREV};
const SIZE: [u32; 2] = [1480, 920];
const FULL: [u32; 4] = [0, 0, 1280, 720];
const CG: &str = "CGMODE_P";
const SCENE: &str = "SCENEMODE_P";
const MUSIC: &str = "MUSICMODE_P";

fn percent(v: &mut View, atlas: &str, seen: usize, total: usize) {
    let val = if seen == 0 {
        0
    } else {
        (seen * 100 / total).max(1)
    };
    let x = if atlas == MUSIC { 1054 } else { 1175 };
    for (i, d) in val.to_string().bytes().rev().enumerate() {
        v.atlas(
            40 + i as u32,
            atlas,
            SIZE,
            [x - 41 * i as u32, 642, 38, 48],
            [88 + 38 * u32::from(d - b'0'), 492],
        );
    }
    v.atlas(43, atlas, SIZE, [x + 41, 642, 38, 48], [468, 492]);
}
fn fraction(v: &mut View, id: u32, x: u32, y: u32, n: usize, total: usize) {
    for (i, d) in n.to_string().bytes().rev().enumerate() {
        v.atlas(
            id + i as u32,
            CG,
            SIZE,
            [x - 32 * i as u32, y, 32, 38],
            [88 + 32 * u32::from(d - b'0'), 540],
        );
    }
    for (i, d) in format!("/{total}").bytes().enumerate() {
        v.atlas(
            id + 2 + i as u32,
            CG,
            SIZE,
            [
                if i == 0 {
                    x + 37
                } else {
                    x + 56 + 26 * (i as u32 - 1)
                },
                y + if i == 0 { 2 } else { 0 },
                26,
                30,
            ],
            [88 + 26 * u32::from(d - b'/'), 578],
        );
    }
}
fn tile(v: &mut View, id: u32, atlas: &str, [x, y, w, h]: [u32; 4], open: bool, hover: bool) {
    let state = if !open { 3 } else { u32::from(hover) };
    v.atlas(id, atlas, SIZE, [x, y, w, h], [540, 180 * state]);
}
fn thumb(v: &mut View, id: u32, sheet: &str, [x, y, _, _]: [u32; 4], cell: usize, count: usize) {
    let i = cell as u32;
    v.atlas(
        id,
        sheet,
        [918, 166 * count.div_ceil(3) as u32],
        [x + 7, y + 7, 306, 166],
        [306 * (i % 3), 166 * (i / 3)],
    );
}
fn arrow(v: &mut View, id: u32, rect: [u32; 4], next: bool, enabled: bool, hover: bool) {
    let row = if enabled { u32::from(hover) } else { 3 };
    let [x, y, w, h] = rect;
    v.atlas(
        id,
        CG,
        SIZE,
        [x, y - 2, w, h],
        [860, 76 * (row + 4 * u32::from(next))],
    );
}
impl Gallery {
    pub fn draw(&self, v: &mut View, data: &Data, now: u64, path: &str) {
        v.pic(1, FULL, path);
        if self.image.is_some() {
            return;
        }
        let atlas = [CG, SCENE, MUSIC][self.tab as usize];
        let progress = &data.progress;
        let over = |id| self.group.is_none() && self.hover == Some(id);
        let percent_args = match self.tab {
            0 => (progress.cg.len(), 520),
            1 => (progress.scenes.count_ones() as usize, 9),
            _ => (progress.music.count_ones() as usize, 23),
        };
        percent(v, atlas, percent_args.0, percent_args.1);
        for a in &self.areas[self.tab as usize] {
            let id = a.id;
            let hover = u32::from(over(id));
            let rect = a.rect;
            match id {
                0xa00..=0xa02 => {
                    let n = id - 0xa00;
                    v.atlas(
                        10 + n,
                        atlas,
                        SIZE,
                        rect,
                        [n * 180, 123 * if n == self.tab as u32 { 2 } else { hover }],
                    );
                }
                BACK => {
                    v.atlas(14, atlas, SIZE, rect, [0, 492 + 91 * hover]);
                }
                0..=8 if self.tab == 0 => {
                    let g = self.page * PAGE + id as usize;
                    if g >= self.sheets.len() {
                        continue;
                    }
                    let all = range(g);
                    let count = all
                        .clone()
                        .filter(|&n| progress.cg.contains(&(n as u16)))
                        .count();
                    let layer = 60 + id * 8;
                    tile(v, layer, CG, rect, count != 0, over(id));
                    if count != 0 {
                        thumb(
                            v,
                            layer + 1,
                            &format!("CGMODE_THM{:02}", self.page),
                            rect,
                            id as usize,
                            9,
                        );
                        if all.len() > 1 {
                            fraction(v, layer + 2, rect[0] + 172, rect[1] + 132, count, all.len());
                        }
                    }
                }
                0..=8 if self.tab == 1 => {
                    let unlocked = progress.scenes & (1 << id) != 0;
                    let layer = 60 + id * 2;
                    tile(v, layer, SCENE, rect, unlocked, over(id));
                    if unlocked {
                        let elapsed = now.saturating_sub(self.since);
                        if over(id) && elapsed >= 500 {
                            thumb(
                                v,
                                layer + 1,
                                &format!("SCENE_THUMB{id:02}"),
                                rect,
                                ((elapsed / 500 - 1) % 3) as usize,
                                3,
                            );
                        } else {
                            thumb(v, layer + 1, "SCENE_THUMB", rect, id as usize, 9);
                        }
                    }
                }
                0..=7 => {
                    let track = self.first + id as u8 + 1;
                    let state = if self.playing == Some(track) {
                        2
                    } else if progress.music & (1 << (track - 1)) == 0 {
                        3
                    } else {
                        hover
                    };
                    v.atlas(
                        60 + id,
                        "MUSICLIST",
                        [1816, 3100],
                        rect,
                        crate::collection::music_cell(track, state, 908),
                    );
                }
                PREV | NEXT if self.tab == 0 => {
                    let enabled = if id == PREV {
                        self.page > 0
                    } else {
                        self.page < 8
                    };
                    arrow(v, 15 + id - PREV, rect, id == NEXT, enabled, over(id));
                }
                0x200..=0x208 if self.tab == 0 => {
                    let page = id - 0x200;
                    let row = if page == self.page as u32 { 2 } else { hover };
                    v.atlas(20 + page, CG, SIZE, rect, [934 + 46 * (page + 1), 49 * row]);
                }
                PREV | NEXT => {
                    let enabled = if id == PREV {
                        self.first > 0
                    } else {
                        self.first < 15
                    };
                    let row = if enabled { hover } else { 3 };
                    v.atlas(
                        15 + id - PREV,
                        MUSIC,
                        SIZE,
                        rect,
                        [540, 54 * (row + 4 * (id - PREV))],
                    );
                }
                0x102 => {
                    v.atlas(
                        17,
                        MUSIC,
                        SIZE,
                        [1187, 97 + 388 * u32::from(self.first) / 15, 67, 76],
                        [594, 76 * hover],
                    );
                }
                0x200 => {
                    let enabled = data.settings.audible[1];
                    let level = 452 * u32::from(data.settings.volume[1]) / 100;
                    v.atlas(18, MUSIC, SIZE, [469, 650, 466, 38], [661, 0]);
                    if enabled && level != 0 {
                        v.atlas(19, MUSIC, SIZE, [476, 650, level, 38], [668, 38]);
                    }
                    v.atlas(
                        20,
                        MUSIC,
                        SIZE,
                        [442 + level, 631, 67, 76],
                        [594, 76 * if enabled { hover } else { 3 }],
                    );
                }
                _ => {}
            }
        }
        if let Some(g) = self.group {
            v.panel(150, FULL, [0, 0, 0, 203]);
            v.0.get_mut(&150).unwrap()["layer"]["blend"] =
                json!({"stored_byte":{"mode":"alpha_over255"}});
            let all = range(g);
            let pages = all.len().div_ceil(PAGE);
            if pages > 1 {
                for (id, d, x) in [(170, self.sheet + 1, 574), (171, 0, 607), (172, pages, 652)] {
                    let src = if d == 0 {
                        [88, 578]
                    } else {
                        [88 + 32 * d as u32, 540]
                    };
                    v.atlas(
                        id,
                        CG,
                        SIZE,
                        [
                            x,
                            650,
                            if d == 0 { 26 } else { 32 },
                            if d == 0 { 30 } else { 38 },
                        ],
                        src,
                    );
                }
            }
            for a in cells(g, self.sheet) {
                let hover = self.hover == Some(a.id);
                match a.id {
                    BACK => {
                        v.atlas(151, CG, SIZE, a.rect, [0, 492 + 91 * u32::from(hover)]);
                    }
                    PREV | NEXT => {
                        let next = a.id == NEXT;
                        let enabled = if next {
                            self.sheet + 1 < pages
                        } else {
                            self.sheet > 0
                        };
                        arrow(v, 152 + a.id - PREV, a.rect, next, enabled, hover);
                    }
                    id => {
                        let pos = self.sheet * PAGE + id as usize;
                        let open = progress.cg.contains(&((all.start + pos) as u16));
                        tile(v, 1600 + 2 * id, CG, a.rect, open, hover);
                        if open {
                            thumb(v, 1601 + 2 * id, &self.sheets[g], a.rect, pos, all.len());
                        }
                    }
                }
            }
        }
    }
}
