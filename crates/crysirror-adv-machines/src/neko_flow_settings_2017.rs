// SPDX-License-Identifier: MPL-2.0
//! 2017 CConfigScene. Only controls backed by existing engine behaviours
//! are live. Display-mode changes and the other controllers need separate
//! host integration; the native background art includes their labels.
use super::*;

// 420fca..4215cb and 41d294. Load on entry, not on every title return.
const ART: [&str; 10] = [
    "obj/e000_000.bmp",
    "obj/e000_001.bmp",
    "obj/e002_000.bmp",
    "obj/j002_000.bmp",
    "obj/b001_000.bmp",
    "obj/j003_000.bmp",
    "obj/j000_000.bmp",
    "obj/j001_000.bmp",
    "obj/j001_001.bmp",
    "obj/j005_006.bmp",
];

#[derive(Serialize, Deserialize)]
pub(super) struct Page {
    alternate: bool,
    // 421914..421923 copies live +1f8c to scene +b3ec. Old snapshots
    // omit this field; capture their current preferences before editing.
    #[serde(default)]
    entry: Option<[bool; 2]>,
    #[serde(default)]
    entry_no_load_confirm: Option<bool>,
    files: Vec<String>,
    sizes: Vec<[i32; 2]>,
    elapsed: u32,
    leaving: Option<u32>,
    focus: Option<usize>,
    pointer: Option<[i32; 2]>,
    #[serde(default)]
    hints: [u8; 3],
}

impl ContextState {
    pub(crate) fn title_page_assets(&self) -> Option<Vec<String>> {
        let Some(Modal::Title(title)) = &self.flags.modal else {
            return None;
        };
        if let Some(page) = &title.data {
            return page.pending().then(|| page.assets());
        }
        let page = title.settings.as_ref()?;
        page.files.is_empty().then(|| page.assets())
    }

    pub(crate) fn bind_title_page(
        &mut self,
        files: Vec<String>,
        sizes: Vec<[i32; 2]>,
        occupied: [u8; 11],
    ) -> Result<()> {
        let Some(Modal::Title(title)) = &mut self.flags.modal else {
            anyhow::bail!("Neko page without title")
        };
        if let Some(page) = &mut title.data {
            return page.bind(files, sizes, occupied);
        }
        let page = title
            .settings
            .as_mut()
            .context("Neko config not requested")?;
        ensure!(
            page.files.is_empty() && Page::valid_art(&files, &sizes),
            "invalid Neko config artwork or duplicate binding"
        );
        page.files = files;
        page.sizes = sizes;
        Ok(())
    }
}

// 42163d..42178b, 41db09/41db64, 41dfc2..41e0ae.
// art, column, column count, x, y
const ITEMS: [(usize, usize, usize, i32, i32); 6] = [
    (7, 0, 3, 1010, 60),
    (7, 1, 3, 1010, 143),
    (7, 2, 3, 1010, 226),
    (9, 5, 8, 87, 390),
    (9, 6, 8, 87, 413),
    // 41da5a / 41e024, entry 18 controls confirmation on load.
    (9, 3, 8, 87, 344),
];

impl Page {
    pub(super) fn new(
        globals: &BTreeMap<u32, i32>,
        entry: [bool; 2],
        no_load_confirm: bool,
    ) -> Self {
        Self {
            entry: Some(entry),
            entry_no_load_confirm: Some(no_load_confirm),
            // 4211ed tests bit 1 of +2f48, relative to Global +2f30.
            alternate: globals.get(&6).copied().unwrap_or_default() & 2 != 0,
            files: Vec::new(),
            sizes: Vec::new(),
            elapsed: 0,
            leaving: None,
            focus: None,
            pointer: None,
            hints: [0; 3],
        }
    }
    pub(super) fn assets(&self) -> Vec<String> {
        let mut paths = ART.map(str::to_owned);
        if self.alternate {
            paths[5] = "sys_2/obj/j003_001.bmp".into();
        }
        paths.into()
    }
    fn valid_art(files: &[String], sizes: &[[i32; 2]]) -> bool {
        files.len() == ART.len()
            && files.iter().all(|p| VfsPath::new(Mount::Asset, p).is_ok())
            && sizes.len() == ART.len()
            && sizes.iter().flatten().all(|n| (1..=16384).contains(n))
            && sizes[8][1] % 3 == 0
            && ITEMS.iter().all(|&(file, _, cols, _, _)| {
                sizes[file][0] % cols as i32 == 0 && sizes[file][1] % 5 == 0
            })
    }
    pub(super) fn valid(&self) -> bool {
        self.elapsed <= 30
            && self.hints.iter().all(|&t| t <= 15)
            && self.focus.is_none_or(|n| n < ITEMS.len())
            && self
                .leaving
                .is_none_or(|t| t < 30 && self.elapsed == 30 && self.focus.is_none())
            && (self.elapsed == 30 || self.focus.is_none())
            && (Self::valid_art(&self.files, &self.sizes)
                || (self.files.is_empty() && self.sizes.is_empty() && self.elapsed == 0))
    }
    pub(super) fn elapsed(&self) -> u32 {
        self.elapsed
    }
    pub(super) fn closing(&self) -> bool {
        self.leaving == Some(29)
    }
    pub(super) fn tick(&mut self) -> bool {
        if self.files.is_empty() {
            return false;
        }
        if let Some(t) = &mut self.leaving {
            *t += 1;
        } else if self.elapsed < 30 {
            self.elapsed += 1;
        } else {
            return false;
        }
        true
    }
    fn rect(&self, i: usize, width: u32) -> [i32; 4] {
        let (file, _, cols, x, y) = ITEMS[i];
        [
            x,
            y,
            self.sizes[file][0] / cols as i32,
            self.sizes[file][1] / 5,
        ]
        .map(|n| scale(n, width))
    }

    pub(super) fn input(
        &mut self,
        scene: &mut Scene,
        width: u32,
        frame: &InputFrame,
        keys: u64,
        no_confirm: &mut bool,
        no_help: &mut bool,
        no_load_confirm: &mut bool,
    ) -> Result<()> {
        if self.elapsed != 30 || self.leaving.is_some() {
            return Ok(());
        }
        let entry = *self.entry.get_or_insert([*no_confirm, *no_help]);
        let entry_no_load = *self.entry_no_load_confirm.get_or_insert(*no_load_confirm);
        let p = [frame.pointer_x, frame.pointer_y];
        let click = keys & buttons::MOUSE_LEFT != 0;
        let old = self.focus;
        if click || self.pointer != Some(p) {
            self.pointer = Some(p);
            self.focus = (0..ITEMS.len()).find(|&i| {
                let [x, y, w, h] = self.rect(i, width);
                (x..x + w).contains(&p[0]) && (y..y + h).contains(&p[1])
            });
        }
        // Keep the adapter keyboard fallback on the same activation path.
        if !click && keys & (buttons::UP | buttons::DOWN) != 0 {
            let delta = if keys & buttons::UP != 0 {
                ITEMS.len() - 1
            } else {
                1
            };
            self.focus = Some(self.focus.map_or(2, |i| (i + delta) % ITEMS.len()));
        }
        scene.dirty |= old != self.focus;
        scene.dirty |= hover(&mut self.hints, self.focus);
        let action = if keys & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 {
            Some(2)
        } else if click || keys & (buttons::ENTER | buttons::SPACE) != 0 {
            self.focus
        } else {
            None
        };
        match action {
            // 422a4d calls 46b7d7: both +2c and +180 are 1 in defaults.
            Some(0) => {
                *no_confirm = false;
                *no_help = false;
                *no_load_confirm = false;
            }
            // 422474 compares display modes, but even an unchanged mode
            // reaches 4225f9. 46bde8 copies ECX (backup) to EDI (live).
            // Unlike Back, restoring the entry values leaves Config open.
            Some(1) => {
                [*no_confirm, *no_help] = entry;
                *no_load_confirm = entry_no_load;
            }
            // 422436..422468 pops the suspended scene with 30 ticks.
            Some(2) => {
                self.leaving = Some(0);
                self.focus = None;
            }
            // Config entries 20 and 21, 41ef80 / 41efec. Positive
            // settings enable confirmations (+210c) and hints (+1fb8).
            Some(3) => *no_confirm = !*no_confirm,
            Some(4) => *no_help = !*no_help,
            Some(5) => *no_load_confirm = !*no_load_confirm,
            Some(_) => unreachable!(),
            None => return Ok(()),
        }
        scene.dirty = true;
        Ok(())
    }

    pub(super) fn draw(
        &self,
        layers: &mut Layers,
        canvas: [u32; 2],
        no_confirm: bool,
        no_help: bool,
        no_load_confirm: bool,
    ) -> bool {
        if self.elapsed < 30 {
            return false;
        }
        layers.clear();
        let width = canvas[0];
        let mut image = |id: u32, file: usize, rect: [i32; 4], uv: [f32; 4]| {
            layers.insert(
                id,
                json!({"id":id,"order":[90000,id],"rect":rect,"uv":uv,
                "paint":{"kind":"image","asset":self.files[file],"tint":[255,255,255,255]}}),
            );
        };
        // Settled positions of the two moving edges (42119d..4211d0).
        // The native decorative background scroll is not yet reproduced.
        for (file, (x, y)) in [
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 48),
            (0, 675),
            (79, 61),
            (-19, -3),
        ]
        .into_iter()
        .enumerate()
        {
            let [w, h] = self.sizes[file];
            let mut r = [x, y, w, h];
            let mut uv = [0., 0., 1., 1.];
            if file == 3 {
                // The j002 layer is clipped between the moving edges.
                r[3] = h.min(675 - 48);
                uv[3] = r[3] as f32 / h as f32;
            }
            image(91200 + file as u32, file, r.map(|n| scale(n, width)), uv);
        }
        for (i, &(file, col, cols, _, _)) in ITEMS.iter().enumerate() {
            let checked = match i {
                3 => !no_confirm,
                4 => !no_help,
                5 => !no_load_confirm,
                _ => false,
            };
            let row = 2 * usize::from(checked) + usize::from(self.focus == Some(i));
            image(
                91210 + i as u32,
                file,
                self.rect(i, width),
                cell(col, cols, row),
            );
        }
        // 4217e9..42186a divides the help sheet into three horizontal
        // strips; 453cf9 gates their drawing with the +1fb8 preference.
        if !no_help {
            for (i, &t) in self.hints.iter().enumerate() {
                if t == 0 {
                    continue;
                }
                let [w, h] = self.sizes[8];
                let id = 91220 + i as u32;
                let rect = [790, 683, w, h / 3].map(|n| scale(n, width));
                let uv = [0., i as f32 / 3., 1., (i + 1) as f32 / 3.];
                layers.insert(id,json!({"id":id,"order":[90000,id],"rect":rect,"uv":uv,
                    "paint":{"kind":"image","asset":self.files[8],"tint":[255,255,255,hint_alpha(t)]}}));
            }
        }
        if let Some(t) = self.leaving {
            blackout(layers, canvas, t, 30);
        }
        true
    }
}
