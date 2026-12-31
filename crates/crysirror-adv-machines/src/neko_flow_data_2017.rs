// SPDX-License-Identifier: MPL-2.0
//! CDataScene in Load mode (42a0c9 -> 44b220). The title owns the
//! suspended flow, and the worker probes only the scoped native save bank.
use super::*;

const ART: [&str; 13] = [
    "obj/e000_000.bmp",
    "obj/e000_001.bmp",
    "obj/e002_000.bmp",
    "obj/e003_000.bmp",
    "obj/e001_000.bmp",
    "obj/e005_000.bmp",
    "obj/e006_001.bmp",
    "obj/e006_000.bmp",
    "obj/e007_001.bmp",
    "obj/e007_002.bmp",
    "obj/e007_003.bmp",
    "obj/e004_000.bmp",
    "obj/e004_001.bmp",
];

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
enum Focus {
    Tab(usize),
    Side(usize),
}

#[derive(Serialize, Deserialize)]
pub(super) struct Page {
    files: Vec<String>,
    sizes: Vec<[i32; 2]>,
    occupied: [u8; 11],
    page: usize,
    entry: u32,
    slide: u32,
    leaving: Option<u32>,
    focus: Option<Focus>,
}

#[derive(PartialEq, Eq)]
pub(super) enum Action {
    Stay,
    Config,
}

impl ContextState {
    pub(crate) fn loading_data_page(&self) -> bool {
        matches!(&self.flags.modal,Some(Modal::Title(t)) if t.data.is_some())
    }

    pub(crate) fn data_slots(mut exists: impl FnMut(&str) -> Result<bool>) -> Result<[u8; 11]> {
        let mut occupied = [0u8; 11];
        for (page, mask) in occupied.iter_mut().enumerate() {
            for i in 0..8 {
                let slot = 1 + page * 8 + i;
                if exists(&format!("save/save{slot:03}.sav"))? {
                    *mask |= 1 << i;
                }
            }
        }
        Ok(occupied)
    }
}

impl Page {
    pub(super) fn new(last: i32) -> Result<Self> {
        // 44c2cd: one-based Global[0], zero selects page zero.
        ensure!(
            (0..=88).contains(&last),
            "invalid Neko last save index {last}"
        );
        Ok(Self {
            files: vec![],
            sizes: vec![],
            occupied: [0; 11],
            page: (last as usize).saturating_sub(1) / 8,
            entry: 0,
            slide: 0,
            leaving: None,
            focus: None,
        })
    }
    pub(super) fn assets(&self) -> Vec<String> {
        ART.iter().map(|s| s.to_string()).collect()
    }
    pub(super) fn pending(&self) -> bool {
        self.files.is_empty()
    }
    pub(super) fn elapsed(&self) -> u32 {
        self.entry
    }
    pub(super) fn closing(&self) -> bool {
        self.leaving == Some(29)
    }

    fn check_slots(mask: u8, page: usize) -> Result<()> {
        ensure!(
            mask == 0,
            "Neko native save slot {:03} requires retail record decoding",
            page * 8 + 1 + mask.trailing_zeros() as usize
        );
        Ok(())
    }

    fn valid_art(files: &[String], sizes: &[[i32; 2]]) -> bool {
        files.len() == ART.len()
            && sizes.len() == ART.len()
            && files
                .iter()
                .all(|path| VfsPath::new(Mount::Asset, path).is_ok())
            && sizes.iter().flatten().all(|d| (1..=16384).contains(d))
            && [(3, 1, 2), (4, 11, 5), (5, 8, 5), (7, 10, 1), (12, 9, 5)]
                .into_iter()
                .all(|(i, x, y)| sizes[i][0] % x == 0 && sizes[i][1] % y == 0)
    }
    pub(super) fn valid(&self) -> bool {
        self.page < 11
            && self.occupied[self.page] == 0
            && self.entry <= 30
            && self.slide <= 20
            && (self.entry == 30
                || (self.slide == 0 && self.focus.is_none() && self.leaving.is_none()))
            && self.leaving.is_none_or(|t| t < 30)
            && match self.focus {
                None => true,
                Some(Focus::Tab(n)) => n < 11,
                Some(Focus::Side(n)) => (1..9).contains(&n),
            }
            && if self.pending() {
                self.sizes.is_empty() && self.entry == 0
            } else {
                Self::valid_art(&self.files, &self.sizes)
            }
    }
    pub(super) fn bind(
        &mut self,
        files: Vec<String>,
        sizes: Vec<[i32; 2]>,
        occupied: [u8; 11],
    ) -> Result<()> {
        ensure!(
            self.pending() && Self::valid_art(&files, &sizes),
            "invalid Neko load artwork or duplicate binding"
        );
        Self::check_slots(occupied[self.page], self.page)?;
        self.files = files;
        self.sizes = sizes;
        self.occupied = occupied;
        Ok(())
    }
    pub(super) fn tick(&mut self) -> bool {
        if self.pending() {
            return false;
        }
        if let Some(t) = &mut self.leaving {
            *t += 1;
        } else if self.entry < 30 {
            self.entry += 1;
        } else if self.slide < 20 {
            self.slide += 1;
        } else {
            return false;
        }
        true
    }

    // The hit rectangles do not move when the selected art is raised.
    fn rect(&self, key: Focus) -> [i32; 4] {
        match key {
            Focus::Tab(n) => [
                423 + 56 * n as i32,
                632,
                self.sizes[4][0] / 11,
                self.sizes[4][1] / 5,
            ],
            Focus::Side(n) => [
                1114,
                if n == 8 { 617 } else { 34 + 54 * n as i32 },
                self.sizes[12][0] / 9,
                self.sizes[12][1] / 5,
            ],
        }
    }
    pub(super) fn input(
        &mut self,
        scene: &mut Scene,
        width: u32,
        frame: &InputFrame,
        keys: u64,
    ) -> Result<Action> {
        if self.entry < 30 || self.leaving.is_some() {
            return Ok(Action::Stay);
        }
        // 4580fd disables Save when entering from the title. Empty slots
        // are disabled by 450a8e, so they never consume confirmation.
        let hit = (0..11)
            .map(Focus::Tab)
            .chain((1..9).map(Focus::Side))
            .find(|&key| {
                let [x, y, w, h] = self.rect(key).map(|v| scale(v, width));
                (x..x + w).contains(&frame.pointer_x) && (y..y + h).contains(&frame.pointer_y)
            });
        scene.dirty |= self.focus != hit;
        self.focus = hit;
        let click = keys & buttons::MOUSE_LEFT != 0;
        if keys & (buttons::MOUSE_RIGHT | buttons::ESCAPE) != 0
            || (click && hit == Some(Focus::Side(8)))
        {
            // 458f6b -> 459850 pops the scene over 30 ticks.
            self.leaving = Some(0);
            scene.dirty = true;
        } else if click && self.slide == 20 {
            match hit {
                Some(Focus::Tab(n)) if n != self.page => {
                    Self::check_slots(self.occupied[n], n)?;
                    self.page = n;
                    self.slide = 0;
                    scene.dirty = true;
                }
                Some(Focus::Side(5)) => {
                    scene.dirty = true;
                    return Ok(Action::Config);
                }
                Some(Focus::Side(n @ (2..=4 | 6..=7))) => {
                    anyhow::bail!("unsupported Neko data sidebar action {n} (4584b5)")
                }
                _ => {}
            }
        }
        Ok(Action::Stay)
    }

    pub(super) fn draw(&self, layers: &mut Layers, canvas: [u32; 2], _no_help: bool) -> bool {
        if self.entry < 30 {
            return false;
        }
        layers.clear();
        let mut id = 91300u32;
        let mut draw = |file: usize, rect: [i32; 4], uv: [f32; 4], alpha: u32| {
            let rect = rect.map(|v| scale(v, canvas[0]));
            layers.insert(
                id,
                json!({"id":id,"order":[90000,id],"rect":rect,"uv":uv,
              "paint":{"kind":"image","asset":self.files[file],"tint":[255,255,255,alpha]}}),
            );
            id += 1;
        };
        let full = [0., 0., 1., 1.];
        let rect = |i: usize, x, y| {
            let [w, h] = self.sizes[i];
            [x, y, w, h]
        };
        for i in 0..2 {
            draw(i, rect(i, 0, 0), full, 255);
        }
        for n in 0..11 {
            let key = Focus::Tab(n);
            let state = 2 * usize::from(n == self.page) + usize::from(self.focus == Some(key));
            let mut r = self.rect(key);
            if state != 0 {
                r[1] -= 6;
            }
            draw(4, r, cell(n, 11, state), 255);
        }
        draw(2, rect(2, 0, 0), full, 255);
        draw(
            3,
            [0, 0, self.sizes[3][0], self.sizes[3][1] / 2],
            [0., 0.5, 1., 1.],
            255,
        );
        // 451590 -> 4500e0, 44df14. Only the slot group translates.
        let alpha = self.slide * 255 / 20;
        let dx = -64 * (20 - self.slide as i32) / 20;
        for i in 0..8 {
            let x = dx + 536 * (i / 4);
            let y = 122 * (i % 4);
            draw(
                5,
                [x + 30, y + 101, self.sizes[5][0] / 8, self.sizes[5][1] / 5],
                cell(0, 8, 4),
                alpha,
            );
            // 44e67b..44f98f substitutes dashes for the five empty
            // date/time fields but draws the separators independently.
            for start in [
                250, 262, 274, 286, 307, 319, 340, 352, 372, 384, 403, 415, 434, 446,
            ] {
                draw(8, rect(8, x + start, y + 158), full, alpha);
            }
            for (file, start) in [(9, 298), (9, 331), (10, 396), (10, 427)] {
                draw(file, rect(file, x + start, y + 158), full, alpha);
            }
            draw(6, rect(6, x + 35, y + 110), full, alpha);
            // 44fd86 subtracts 80 only for the displayed history number.
            let number = (self.page % 10) * 8 + i as usize + 1;
            for (j, digit) in [number / 10, number % 10].into_iter().enumerate() {
                let [w, h] = self.sizes[7];
                draw(
                    7,
                    [x + 69 + 18 * j as i32, y + 105, w / 10, h],
                    [digit as f32 / 10., 0., (digit + 1) as f32 / 10., 1.],
                    alpha,
                );
            }
        }
        draw(11, rect(11, 1117, 0), full, 255);
        for n in 0..9 {
            let key = Focus::Side(n);
            let state = if n == 0 {
                4
            } else {
                2 * usize::from(n == 1) + usize::from(self.focus == Some(key))
            };
            let mut r = self.rect(key);
            if state != 0 && state != 4 {
                r[0] -= 12;
            }
            draw(12, r, cell(n, 9, state), 255);
        }
        if let Some(t) = self.leaving {
            blackout(layers, canvas, t, 30);
        }
        true
    }
}
