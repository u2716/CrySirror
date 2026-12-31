// SPDX-License-Identifier: MPL-2.0
//! Application scene 12. Keep the player's radio selection, slider and
//! audition state separate from host display/window preferences.
use super::*;

pub(super) const ASSETS: &[u32] = &[
    0x62ffcb, 0x630022, 0x6301f1, 0x63030e, 0x6304fd, 0x63068d, 0x6307f9, 0x6308ec, 0x630a9f,
    0x630afe,
];
pub(super) const SAMPLES: [u32; 3] = [0x62f8fd, 0x62f81d, 0x62f727];
const BARS: [[i32; 2]; 6] = [
    [112, 446],
    [350, 174],
    [350, 378],
    [589, 174],
    [589, 242],
    [589, 310],
];
const PAIRS: [[i32; 2]; 7] = [
    [70, 174],
    [70, 242],
    [70, 310],
    [70, 378],
    [308, 242],
    [308, 310],
    [68, 538],
];
const VOICES: [[i32; 2]; 13] = [
    [546, 378],
    [641, 378],
    [546, 402],
    [641, 402],
    [546, 426],
    [641, 426],
    [356, 450],
    [451, 450],
    [546, 450],
    [641, 450],
    [356, 474],
    [451, 474],
    [546, 474],
];

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Settings {
    // 414130: +4, +8/+C/+20/+10, +30, +1C/+14/+18/+24/+28/+2C, +194.
    display: u8,
    switches: [bool; 4],
    mode: u8,
    levels: [i32; 6],
    voices: [bool; 13],
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            display: 0,
            switches: [true, true, false, false],
            mode: 0,
            levels: [100, 50, 50, 80, 100, 80],
            voices: [true; 13],
        }
    }
}

// 630390, 63055E, 6306F3, 63085F, 63094D. All five atlases
// use integer hit extents and row 2 for the latched state.
fn control(id: usize) -> (usize, [i32; 2], usize, usize) {
    match id {
        16..=29 => {
            let i = id - 16;
            let [x, y] = PAIRS[i / 2];
            (
                4,
                [x + 95 * (i % 2) as i32, y],
                [0, 1, 2, 3, 4, 5, 4, 5, 6, 7, 4, 5, 8, 9][i],
                10,
            )
        }
        30..=41 => {
            let [x, y] = BARS[(id - 30) / 2];
            (5, [x + if id % 2 == 0 { -42 } else { 106 }, y], id % 2, 2)
        }
        42..=44 => (6, [695, 150 + (id - 42) as i32 * 68], 0, 1),
        45..=47 => (7, [68 + (id - 45) as i32 * 63, 514], id - 45, 3),
        48..=60 => (8, VOICES[id - 48], id - 48, 13),
        _ => unreachable!(),
    }
}

impl Settings {
    pub(super) fn valid(&self) -> bool {
        matches!(self.display, 0 | 16 | 32)
            && self.mode <= 4
            && self
                .levels
                .iter()
                .all(|v| (0..=100).contains(v) && v % 10 == 0)
    }
    // 635DDD..635E60, 500/1000 of system effect level.
    pub(super) fn effect_level(&self) -> i32 {
        self.levels[4] / 2
    }
    pub(super) fn preview_level(&self, i: usize) -> i32 {
        self.levels[i + 3]
    }
    // 62F9C0 chooses the latched cells independently of hover. 16
    // selects indices 1 and 2 together; 32 selects 1 and 3 together.
    fn selected(&self, id: usize) -> bool {
        match id {
            16 => self.display == 0,
            17 => self.display != 0,
            18 => self.display == 16,
            19 => self.display == 32,
            20..=27 => self.switches[(id - 20) / 2] == (id % 2 == 0),
            28 => self.mode == 2,
            29 => self.mode == 0,
            45..=47 => self.mode == [3, 4, 1][id - 45],
            48..=60 => self.voices[id - 48],
            _ => false,
        }
    }
    pub(super) fn hit(&self, p: &Page, f: &InputFrame) -> Option<usize> {
        (16..=60).find(|&id| {
            if self.selected(id) && id < 48 {
                return false;
            }
            let (im, xy, _, n) = control(id);
            p.images[im].hit(xy, [n as i32, 3], f)
        })
    }
    // 63248D..6327FF tests action-down, so dragging across the bar
    // updates even in frames with no new edge.
    pub(super) fn slide(&mut self, p: &Page, f: &InputFrame) -> bool {
        let bar = &p.images[9];
        for (i, xy) in BARS.into_iter().enumerate() {
            if bar.hit(xy, [1, 1], f) {
                let percentage = (f.pointer_x - xy[0]) * 100 / bar.size[0];
                let value = ((percentage + 5) / 10) * 10;
                return std::mem::replace(&mut self.levels[i], value) != value;
            }
        }
        false
    }
    pub(super) fn click(&mut self, id: usize) {
        match id {
            16..=19 => self.display = [0, 32, 16, 32][id - 16],
            20..=27 => self.switches[(id - 20) / 2] = id % 2 == 0,
            28 => self.mode = 2,
            29 => self.mode = 0,
            30..=41 => {
                let value = &mut self.levels[(id - 30) / 2];
                *value = (*value + if id % 2 == 0 { -10 } else { 10 }).clamp(0, 100);
            }
            45..=47 => self.mode = [3, 4, 1][id - 45],
            48..=60 => self.voices[id - 48] = !self.voices[id - 48],
            _ => unreachable!(),
        }
    }
    pub(super) fn draw(
        &self,
        p: &Page,
        hover: Option<usize>,
        audition: [bool; 3],
        out: &mut Layers,
        alpha: u32,
    ) {
        for i in 16..=60 {
            let (im, [x, y], col, n) = control(i);
            let im = &p.images[im];
            let row = if self.selected(i) || ((42..=44).contains(&i) && audition[i - 42]) {
                2
            } else {
                u32::from(hover == Some(i))
            };
            im.draw(
                out,
                92001 + i as u32,
                [x, y, im.size[0] / n as i32, im.size[1] / 3],
                alpha,
                Some([col as u32, row, n as u32, 3]),
            );
        }
        let bar = &p.images[9];
        for (i, [x, y]) in BARS.into_iter().enumerate() {
            let id = 92062 + i as u32;
            let width = (self.levels[i] / 10) * bar.size[0] / 10;
            if width > 0 && alpha > 0 {
                bar.draw(out, id, [x, y, width, bar.size[1]], alpha, None);
                if let Some(layer) = out.get_mut(&id) {
                    layer["uv"] = json!([0, 0, width as f32 / bar.size[0] as f32, 1]);
                }
            }
        }
        // 62F687 draws literal digit cells 1, 0, 0 in the footer.
        let digits = &p.images[10];
        for (i, x) in [707, 729, 738].into_iter().enumerate() {
            digits.draw(
                out,
                92068 + i as u32,
                [x, 550, digits.size[0] / 10, digits.size[1]],
                alpha,
                Some([u32::from(i == 0), 0, 10, 1]),
            );
        }
    }
}
