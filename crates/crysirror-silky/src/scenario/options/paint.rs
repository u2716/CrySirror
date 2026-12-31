use super::*;
type Rect = [u32; 4];

pub(super) fn stored(op: &mut Value) {
    op["layer"]["blend"] = json!({"stored_byte":{"mode":"alpha_over255"}});
}

// Clip the atlas source by the same number of pixels as the destination.
// The rail is outside this viewport and must stay clickable below the footer.
// SYSTEM_COVER spans two 612 px screens. SOUND_COVER has a 650 px viewport.
pub(super) fn viewport(
    [x, y, w, h]: Rect,
    [u, v]: [u32; 2],
    scroll: u32,
    sound: bool,
) -> Option<(Rect, [u32; 2])> {
    let range = viewport_range(sound);
    let top = y.max(scroll + range.start);
    let end = (y + h).min(scroll + range.end);
    if top >= end || w == 0 {
        return None;
    }
    Some(([x, top - scroll, w, end - top], [u, v + (top - y)]))
}

struct Sheet<'a> {
    view: &'a mut View,
    sound: bool,
    scroll: u32,
}
impl Sheet<'_> {
    fn part(&mut self, id: u32, r: Rect, src: [u32; 2]) {
        if let Some((dest, uv)) = viewport(r, src, self.scroll, self.sound) {
            self.fixed(id, dest, uv);
        }
    }
    fn fixed(&mut self, id: u32, r: Rect, src: [u32; 2]) {
        let name = if self.sound { "SOUND_P" } else { "SYSTEM_P" };
        stored(self.view.atlas(id, name, [2300, 920], r, src));
    }
    fn volume(&mut self, k: u32, a: &profile::Area, pct: u8, distance: u32, on: bool, state: u32) {
        let [x, y, ..] = a.rect;
        let small = a.id >= 0x500;
        let (start, top, w, h, step) = if small {
            (x + 445, y - 30, 15, 18, 17)
        } else {
            (x + 383, y - 28, 19, 24, 23)
        };
        let sy = if small { 253 } else { 228 };
        let digit = |n: u32| [653 + w * n, sy];
        self.part(
            k,
            [start, if small { top + 5 } else { top - 1 }, w, h],
            digit(10),
        );
        let mut number = u32::from(pct);
        for i in 1..=3 {
            self.part(k + i, [start - step * i, top, w, h], digit(number % 10));
            number /= 10;
            if number == 0 {
                break;
            }
        }
        if small {
            self.part(k + 4, [x + 13, y + 12, 254, 40], [653, 108]);
        } else {
            self.part(k + 4, [x + 21, y + 13, 364, 36], [653, 0]);
        }
        if on {
            let (left, src) = if small {
                (x + 28, [668, 152])
            } else {
                (x + 27, [659, 39])
            };
            self.part(k + 5, [left, y + 16, distance, 30], src);
        } else {
            self.part(k + 5, [x + 15, y + 18, 27, 27], [653, 271]);
        }
        self.part(
            k + 6,
            [x + distance, y, 56, 65],
            [498, 308 + 65 * if on { state } else { 3 }],
        );
    }

    fn item(&mut self, d: &Data, k: u32, a: &profile::Area, state: u32) {
        let r = a.rect;
        let [x, y, ..] = r;
        let on = selected(d, self.sound, a.id);
        if let Some((pct, length, _)) = level(d, self.sound, a.id) {
            let distance = length * u32::from(pct) / 100;
            if self.sound {
                self.volume(k, a, pct, distance, on, state);
            } else if on || a.id >= 0x800 {
                self.part(k, [x + distance, y, 36, 43], [498, 308 + 43 * state]);
            }
        } else if self.sound {
            self.part(
                k,
                [x - u32::from(matches!(a.id, 0x100 | 0x300)), y, 54, 44],
                [1019, 44 * (state + if on { 0 } else { 3 })],
            );
        } else {
            let active = if on { 2 } else { state };
            match a.id >> 8 {
                10 => self.part(k, r, [42, 468 + 35 * active]),
                12 => {
                    let n = a.id & 255;
                    self.part(
                        k,
                        [x, 1003 + 53 * (n / 2), 477, 45],
                        [653 + 477 * (n % 2), 180 * (n / 2) + 45 * active],
                    );
                }
                _ => self.part(
                    k,
                    [x, y + u32::from(matches!(a.id, 0xb06..=0xb08)), 42, 35],
                    [0, 468 + 35 * (state + if on { 0 } else { 3 })],
                ),
            }
        }
    }
}

fn outlined(v: &mut View, id: u32, [x, y, w, h]: Rect, size: u32, s: &str) {
    if s.is_empty() {
        return;
    }
    for (i, (l, t)) in [(0, 1), (2, 1), (1, 0), (1, 2)].into_iter().enumerate() {
        v.text(id + i as u32, [x + l, y + t, w, h], size, [0, 0, 0, 255], s);
    }
    v.text(id + 4, [x + 1, y + 1, w, h], size, [255; 4], s);
}

const SAMPLE: &str = "メッセージサンプル";
impl Panel {
    pub(in crate::scenario) fn step_sample(&mut self, s: &Settings, now: u64) {
        if self.sound || self.reset || self.extra.is_some() {
            return;
        }
        if self.sample_end.is_some_and(|t| now.saturating_sub(t) > 900) {
            self.visible = 0;
            self.sample_end = None;
        }
        self.visible = self.sample.reveal(s, SAMPLE, self.visible, now);
        if self.visible == SAMPLE.chars().count() {
            self.sample_end.get_or_insert(now);
        }
    }
    fn preview(&self, v: &mut View, d: &Data) {
        let [r, g, b, t] = d
            .settings
            .window_color
            .map(|p| (u32::from(p) * 255 / 100) as u8);
        if let Some((rect, src)) = viewport([31, 380, 468, 58], [31, 380], self.scroll, false) {
            stored(v.atlas(402, "TITLE_BG_00", [1280, 720], rect, src));
            v.panel(403, rect, [r, g, b, 255 - t]);
            stored(v.0.get_mut(&403).unwrap());
            if let Some(y) = 392u32.checked_sub(self.scroll).filter(|y| *y >= 30) {
                outlined(
                    v,
                    404,
                    [138, y, 348, 41],
                    28,
                    &SAMPLE.chars().take(self.visible).collect::<String>(),
                );
            }
        }
    }

    pub(super) fn draw(&self, v: &mut View, c: &Controls, d: &Data) {
        v.0.clear();
        let page = self.sound as usize;
        let (bg, cover, y, h) = if self.sound {
            ("SOUND_BG", "SOUND_COVER", 10, 1015)
        } else {
            ("SYSTEM_BG", "SYSTEM_COVER", 30, 1224)
        };
        v.pic(400, FULL, &format!("silky/layer/{bg}.AKB"));
        if let Some((r, src)) = viewport([0, y, 980, h], [0, 0], self.scroll, self.sound) {
            stored(v.atlas(401, cover, [980, h], r, src));
        }
        if !self.sound {
            self.preview(v, d);
        }
        let mut sheet = Sheet {
            view: v,
            sound: self.sound,
            scroll: self.scroll,
        };
        let max = self.max_scroll();
        for (n, a) in c.pages[page].iter().enumerate() {
            let k = 410 + n as u32 * 7;
            let state = if self.held == Some(n) {
                2
            } else {
                u32::from(self.focus == Some(n))
            };
            let [x, y, ..] = a.rect;
            match a.id {
                0xd00 | 0xd01 => {
                    let down = a.id == 0xd01;
                    let disabled = self.scroll == if down { max } else { 0 };
                    sheet.fixed(
                        k,
                        a.rect,
                        [
                            372,
                            u32::from(down) * 216 + 54 * if disabled { 3 } else { state },
                        ],
                    );
                }
                RAIL => sheet.fixed(
                    k,
                    [x, y + self.scroll * 487 / max, 65, 77],
                    [
                        498,
                        77 * if self.held == Some(n) {
                            2
                        } else if self.pointer.is_some_and(|[_, py]| {
                            state == 1
                                && (0..77).contains(&(py - (y + self.scroll * 487 / max) as i32))
                        }) {
                            1
                        } else {
                            0
                        },
                    ],
                ),
                0xe00 | 0xe01 => {
                    let tab = a.id & 1;
                    sheet.fixed(
                        k,
                        a.rect,
                        [
                            186 * tab,
                            if tab == page as u32 { 236 } else { 117 * state },
                        ],
                    );
                }
                0xf00 => sheet.fixed(k, a.rect, [426, 74 * state]),
                0x1000 => sheet.fixed(k, a.rect, [565, 91 * state]),
                _ => sheet.item(d, k, a, state),
            }
        }
        if let Some(hint) = self.focus.and_then(|n| c.hints[page].get(n)) {
            outlined(v, 750, [88, 672, 870, 40], 22, hint);
        }
        if self.reset {
            self.question.draw(v, c, None, 810);
        } else if let Some(row) = self.extra {
            v.panel(801, FULL, [0, 0, 0, 127]);
            stored(v.0.get_mut(&801).unwrap());
            stored(v.atlas(802, "DIALOG_P", [1480, 920], [383, 222, 514, 204], [181, 0]));
            v.panel(803, [686, 375, 184, 34], [255; 4]);
            let ink = [25, 87, 148, 255];
            v.text(804, [514, 242, 380, 36], 22, ink, "CrySirror  /  F2  戻る");
            for (i, label, on) in [
                (0, "ムービー（新規開始時）", d.settings.movies),
                (1, "音声後も読了時間を待つ", d.settings.auto_voice_wait),
            ] {
                let [x, y, w, h] = EXTRA[i];
                let id = 805 + 3 * i as u32;
                if i == row {
                    v.panel(id, [x, y, w, h], [195, 238, 255, 255]);
                }
                v.text(id + 1, [x + 12, y + 8, 325, 32], 21, ink, label);
                v.atlas(
                    id + 2,
                    "SYSTEM_P",
                    [2300, 920],
                    [x + w - 58, y + 5, 42, 35],
                    [0, if on { 468 } else { 573 }],
                );
            }
        }
    }
}
