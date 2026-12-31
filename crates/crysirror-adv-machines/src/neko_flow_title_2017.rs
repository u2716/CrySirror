// SPDX-License-Identifier: MPL-2.0
//! Eden's Ritter CTitleScene: the interactive state (25e0 == 10).
//! The preceding animated logo construction isn't modelled here.
use super::*;

#[path = "neko_flow_data_2017.rs"]
mod data;
#[path = "neko_flow_settings_2017.rs"]
mod settings;

// CTitleScene 4284a7..428c2c, start dialog 42c73d..42c88d.
// Map these through the mounted asset service, including sibling ALPs.
const ART: [&str; 15] = [
    "obj/c000_000.bmp",
    "obj/d001_000.bmp",
    "obj/d002_000.bmp",
    "obj/d004_000.bmp",
    "obj/d004_001.bmp",
    "obj/d008_000.bmp",
    "obj/b002_000.bmp",
    "obj/b001_000.bmp",
    "obj/d006_000.bmp",
    "obj/d007_000.bmp",
    "obj/k000_000.bmp", // ConfirmationWindow message sheet
    "obj/b004_000.bmp", // yes/no
    "obj/k001_000.bmp", // don't ask again
    "obj/d005_000.bmp", // 428b19: first 10 hover hints
    "obj/d008_001.bmp", // 428bef: product information hint
];

// 428c4c..428df8, 4290f8. The first nine controls share one atlas.
// Button 9 and 10 each have their own 1x5 atlas.
const POS: [[i32; 2]; 11] = [
    [347, 444],
    [549, 444],
    [754, 444],
    [347, 502],
    [549, 502],
    [754, 502],
    [347, 560],
    [549, 560],
    [754, 560],
    [1007, 634],
    [1123, 6],
];
const CHOICE: [[i32; 2]; 2] = [[432, 201], [704, 201]];

// CConfirmationWindow 42a71e..42aa9a. Mode 8 uses row 7 of 8.
// The closure timer on +10/+38 (456242..456271) and scene 27's
// pending transition (429b4e..429b58) are distinct.
#[derive(Clone, Copy, Serialize, Deserialize)]
enum Confirmation {
    Opening(u32),
    Prompt,
    Answer(bool, u32),
    Fade(u32),
}

#[derive(Serialize, Deserialize)]
pub(super) struct Title {
    files: Vec<String>,
    sizes: Vec<[i32; 2]>,
    enter: u32,
    choose: bool,
    #[serde(default, rename = "exit")]
    dialog: Option<Confirmation>,
    #[serde(default)]
    resume_available: bool,
    #[serde(default)]
    resuming: bool,
    #[serde(default)]
    no_load_confirm: bool,
    #[serde(default)]
    no_confirm: bool,
    #[serde(default)]
    no_help: bool,
    #[serde(default)]
    settings: Option<settings::Page>,
    #[serde(default)]
    data: Option<data::Page>,
    #[serde(default)]
    hints: [u8; 11],
    pointer: Option<[i32; 2]>,
    focus: Option<usize>,
    launch: Option<(bool, u32)>,
}

impl ContextState {
    pub(crate) fn title_config(bytes: &[u8], main: bool) -> Result<(String, Option<String>)> {
        let key = if main { "MainFlow1" } else { "FirstFlow" };
        let (mut entry, mut music) = (None, None);
        for line in bytes.split(|c| *c == b'\n') {
            let mut tokens = line
                .split(|c| c.is_ascii_whitespace() || *c == 0)
                .filter(|s| !s.is_empty());
            let Some(name) = tokens.next() else { continue };
            let dest = if name.eq_ignore_ascii_case(key.as_bytes()) {
                &mut entry
            } else if name.eq_ignore_ascii_case(b"TitleBGM") {
                &mut music
            } else {
                continue;
            };
            let Some(value) = tokens.next().filter(|v| !v.starts_with(b"//")) else {
                continue;
            };
            let path = sjis(value)?.replace('\\', "/");
            VfsPath::new(Mount::Asset, &path)?;
            *dest = Some(path);
        }
        let entry = entry.with_context(|| format!("missing Neko title {key}"))?;
        ensure!(
            entry
                .split_once('/')
                .is_some_and(|(folder, _)| folder.eq_ignore_ascii_case("flow")
                    || folder.eq_ignore_ascii_case("scr")),
            "invalid Neko title chart"
        );
        Ok((entry, music))
    }
    pub(crate) fn return_assets(view: bool) -> Result<Vec<String>> {
        ensure!(!view, "Neko play_view requires a suspended scene");
        Ok(ART.iter().map(|path| path.to_string()).collect())
    }
    pub(crate) fn has_last_index(&self) -> bool {
        self.flags.banks[0].get(&1).copied().unwrap_or(0) != 0
    }

    // 4292ed -> 46c95c. Only the eight history slots participate in
    // Continue, independent of the manual Load page. Run on the asset worker.
    pub(crate) fn has_history_slot(mut open: impl FnMut(&VfsPath) -> bool) -> Result<bool> {
        for number in 81..=88 {
            let path = VfsPath::new(Mount::Save, &format!("save/save{number:03}.sav"))?;
            if open(&path) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn bind_return(
        &mut self,
        files: Vec<String>,
        sizes: Vec<[i32; 2]>,
        has_history: bool,
    ) -> Result<()> {
        let Some(Modal::Return {
            view: false,
            frames,
        }) = &self.flags.modal
        else {
            anyhow::bail!("Neko title resources without a pending return")
        };
        let title = Title {
            files,
            sizes,
            enter: *frames,
            choose: false,
            dialog: None,
            resume_available: self.has_last_index() && has_history,
            resuming: false,
            no_load_confirm: self.flags.no_load_confirmation,
            no_confirm: self.flags.no_exit_confirmation,
            no_help: self.flags.no_help,
            settings: None,
            data: None,
            hints: [0; 11],
            pointer: None,
            focus: None,
            launch: None,
        };
        ensure!(
            title.valid(),
            "invalid Neko 2017 title artwork or button atlas"
        );
        if !has_history && self.has_last_index() {
            // 46cac0 clears the stale global only after all eight opens fail.
            self.flags.banks[0].insert(1, 0);
        }
        self.flags.modal = Some(Modal::Title(title));
        Ok(())
    }
    pub(crate) fn title_exited(&self) -> bool {
        matches!(&self.flags.modal,Some(Modal::Title(title)) if !title.resuming && matches!(title.dialog,Some(Confirmation::Fade(60))))
    }

    pub(crate) fn resume_slot(&self) -> Option<i32> {
        let Some(Modal::Title(t)) = &self.flags.modal else {
            return None;
        };
        if t.resuming && matches!(t.dialog, Some(Confirmation::Fade(60))) {
            return self.flags.banks[0].get(&1).copied();
        }
        None
    }

    pub(crate) fn take_title_start(&mut self) -> Option<bool> {
        let Some(Modal::Title(title)) = &self.flags.modal else {
            return None;
        };
        let (main, 60) = title.launch? else {
            return None;
        };
        // macrolist.ini separates the persistent Global flags (including
        // GLB_PROLOGUE_OVER) from the per-play Senario bank.
        // 407987..40798d consumes +2fa8 (Global[30]) when the
        // prologue selector launches scene 34.
        if title.choose {
            self.flags.banks[0].remove(&30);
        }
        self.flags.modal = None;
        self.flags.scenario_status = None;
        self.flags.banks[1].clear();
        self.stack.clear();
        self.play_view = false;
        self.voices.clear();
        self.log.clear();
        Some(main)
    }
}

impl Title {
    pub(super) fn no_help(&self) -> bool {
        self.no_help
    }

    pub(super) fn no_load_confirmation(&self) -> bool {
        self.no_load_confirm
    }
    pub(super) fn no_exit_confirmation(&self) -> bool {
        self.no_confirm
    }
    pub(super) fn valid(&self) -> bool {
        // Pre-hint snapshots include just the first 13 assets.
        (self.files.len() == ART.len() || self.files.len() == 13)
            && self.sizes.len() == self.files.len()
            && self.sizes.get(13).is_none_or(|d| d[1] % 10 == 0)
            && self.hints.iter().all(|&t| t <= 15)
            && self
                .files
                .iter()
                .all(|path| VfsPath::new(Mount::Asset, path).is_ok())
            && self.sizes.iter().flatten().all(|d| (1..=16384).contains(d))
            && [(3, 9), (4, 1), (5, 1), (9, 2), (11, 2), (12, 1)]
                .into_iter()
                .all(|(n, cols)| self.sizes[n][0] % cols == 0 && self.sizes[n][1] % 5 == 0)
            && self.sizes[10][1] % 8 == 0
            && self.data.as_ref().is_none_or(|page| {
                self.settings.is_none()
                    && !self.choose
                    && self.dialog.is_none()
                    && self.focus.is_none()
                    && self.launch.is_none()
                    && self.enter == 30
                    && page.valid()
            })
            && self.settings.as_ref().is_none_or(|page| {
                !self.choose
                    && self.dialog.is_none()
                    && self.focus.is_none()
                    && self.launch.is_none()
                    && self.enter == 30
                    && page.valid()
            })
            && self.dialog.is_none_or(|phase| {
                !self.choose
                    && self.launch.is_none()
                    && self.enter == 30
                    && match phase {
                        Confirmation::Opening(t) | Confirmation::Answer(_, t) => t < 30,
                        Confirmation::Fade(t) => t <= 60,
                        Confirmation::Prompt => true,
                    }
            })
            && (!self.resuming || (self.resume_available && self.dialog.is_some()))
            && self.enter <= 30
            && self.focus.is_none_or(|i| i < self.positions().len())
            && self.launch.is_none_or(|(_, t)| t <= 60 && self.enter == 30)
    }

    pub(super) fn tick(&mut self) -> bool {
        if self.enter < 30 {
            self.enter += 1;
            return true;
        }
        if let Some(page) = &mut self.data {
            if page.closing() {
                self.data = None;
                self.pointer = None;
                return true;
            }
            return page.tick();
        }
        if let Some(page) = &mut self.settings {
            if page.closing() {
                self.settings = None;
                self.pointer = None;
                return true;
            }
            return page.tick();
        }
        if let Some(exit) = self.dialog {
            self.dialog = match exit {
                Confirmation::Opening(29) => Some(Confirmation::Prompt),
                Confirmation::Opening(t) => Some(Confirmation::Opening(t + 1)),
                Confirmation::Prompt => return false,
                Confirmation::Answer(yes, 29) => {
                    self.focus = None;
                    self.resuming &= yes;
                    yes.then_some(Confirmation::Fade(0))
                }
                Confirmation::Answer(yes, t) => Some(Confirmation::Answer(yes, t + 1)),
                Confirmation::Fade(t) => Some(Confirmation::Fade((t + 1).min(60))),
            };
            return true;
        }
        if let Some((_, t)) = &mut self.launch {
            *t = (*t + 1).min(60);
            return true;
        }
        false
    }

    fn positions(&self) -> &[[i32; 2]] {
        if self.dialog.is_some() {
            &[[432, 201], [704, 201], [477, 405]]
        } else if self.choose {
            &CHOICE
        } else {
            &POS
        }
    }
    fn button(&self, choose: bool, i: usize, width: u32) -> (usize, [i32; 4], usize, usize) {
        let (art, col, cols) = if choose {
            if self.dialog.is_some() {
                if i == 2 { (12, 0, 1) } else { (11, i, 2) }
            } else {
                (9, i, 2)
            }
        } else if i < 9 {
            (3, i, 9)
        } else {
            (4 + i - 9, 0, 1)
        };
        let [x, y] = if choose { self.positions()[i] } else { POS[i] };
        let [w, h] = self.sizes[art];
        (
            art,
            [x, y, w / cols as i32, h / 5].map(|n| scale(n, width)),
            col,
            cols,
        )
    }

    pub(super) fn input(
        &mut self,
        scene: &mut Scene,
        canvas: [u32; 2],
        frame: &InputFrame,
        keys: u64,
        globals: &mut BTreeMap<u32, i32>,
    ) -> Result<()> {
        if self.enter < 30
            || self.launch.is_some()
            || self
                .dialog
                .is_some_and(|exit| !matches!(exit, Confirmation::Prompt))
        {
            return Ok(());
        }
        if let Some(page) = &mut self.data {
            if page.input(scene, canvas[0], frame, keys)? == data::Action::Config {
                // 4585e0 -> 403c20 replaces the current scene. Returning
                // from configuration pops back to its caller (title).
                self.data = None;
                self.settings = Some(settings::Page::new(
                    globals,
                    [self.no_confirm, self.no_help],
                    self.no_load_confirm,
                ));
            }
            return Ok(());
        }
        if let Some(page) = &mut self.settings {
            return page.input(
                scene,
                canvas[0],
                frame,
                keys,
                &mut self.no_confirm,
                &mut self.no_help,
                &mut self.no_load_confirm,
            );
        }
        let dialog = self.choose || self.dialog.is_some();
        let point = [frame.pointer_x, frame.pointer_y];
        let click = keys & buttons::MOUSE_LEFT != 0;
        let previous = self.focus;
        if self.pointer != Some(point) || click {
            self.pointer = Some(point);
            self.focus = (0..self.positions().len()).find(|&i| {
                if !dialog && i == 2 && !self.resume_available {
                    return false;
                }
                let [x, y, w, h] = self.button(dialog, i, canvas[0]).1;
                (x..x + w).contains(&point[0]) && (y..y + h).contains(&point[1])
            });
        }
        if dialog && keys & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 {
            self.choose = false;
            self.dialog = None;
            self.resuming = false;
            self.focus = None;
            scene.dirty = true;
            return Ok(());
        }
        // Same keyboard fallback as FLOW choices, sharing pointer activation.
        if !click && keys & (buttons::RIGHT | buttons::LEFT | buttons::UP | buttons::DOWN) != 0 {
            let len = self.positions().len();
            let delta = if !dialog && keys & (buttons::UP | buttons::DOWN) != 0 {
                3
            } else {
                1
            };
            let delta = if keys & (buttons::LEFT | buttons::UP) != 0 {
                len - delta
            } else {
                delta
            };
            let mut next = self.focus.map_or(0, |n| (n + delta) % len);
            if !dialog && next == 2 && !self.resume_available {
                next = (next + delta) % len;
            }
            self.focus = Some(next);
        }
        scene.dirty |= previous != self.focus;
        if !dialog && !self.no_help {
            scene.dirty |= hover(&mut self.hints, self.focus);
        }
        if !(click && self.focus.is_some()
            || !click && keys & (buttons::ENTER | buttons::SPACE) != 0)
        {
            return Ok(());
        }
        if self.dialog.is_some() {
            // Keyboard confirmation requires explicit focus in this modal.
            let Some(i) = self.focus else { return Ok(()) };
            if i == 2 {
                // Mode 6 and mode 8 use distinct preferences (+2104, +210c).
                if self.resuming {
                    self.no_load_confirm = !self.no_load_confirm;
                } else {
                    self.no_confirm = !self.no_confirm;
                }
            } else {
                self.dialog = Some(Confirmation::Answer(i == 0, 0));
            }
            scene.dirty = true;
            return Ok(());
        }
        self.hints.fill(0);
        let i = *self.focus.get_or_insert(0);
        // 42a093 tests Global[1000] at +3ed0. Cleared profiles open
        // the two-way panel. 42ccf8 selects MainFlow1 via +2fa8=1000;
        // 42cd06 selects FirstFlow (407a2d / 407a83).
        if self.choose {
            globals.insert(30, if i == 1 { 1000 } else { 0 });
            self.launch = Some((i == 1, 0));
        } else if i == 1 {
            self.data = Some(data::Page::new(globals.get(&0).copied().unwrap_or(0))?);
            self.focus = None;
        } else if i == 2 {
            // Recheck on activation for snapshots created before the gate.
            if !self.resume_available {
                self.focus = None;
                scene.dirty = true;
                return Ok(());
            }
            self.resuming = true;
            self.dialog = Some(if self.no_load_confirm {
                Confirmation::Fade(0)
            } else {
                Confirmation::Opening(0)
            });
            self.focus = None;
        } else if i == 7 {
            // 42a6f8: queue scene 20 (Config) in 30 ticks.
            self.settings = Some(settings::Page::new(
                globals,
                [self.no_confirm, self.no_help],
                self.no_load_confirm,
            ));
            self.focus = None;
        } else if i == 8 {
            // 42a788: a cleared preference goes directly to result 0.
            self.dialog = Some(if self.no_confirm {
                Confirmation::Fade(0)
            } else {
                Confirmation::Opening(0)
            });
            self.focus = None;
        } else if i == 0 && globals.get(&1000).copied().unwrap_or(0) != 0 {
            self.choose = true;
            self.focus = None;
        } else if i == 0 {
            self.launch = Some((false, 0));
        } else {
            // 42ab58 -> 401548. A scene ID alone is not an activation:
            // neither substitute the host quicksave nor unlock galleries.
            let missing = match i {
                3 => "CG viewer (scene 10)",
                4 => "play_view (scene 16)",
                5 => "sound viewer (scene 17)",
                6 => "external manual (42a692)",
                9 => "external survey (42aa9f)",
                10 => "product information (42bfe0)",
                _ => unreachable!(),
            };
            anyhow::bail!("unsupported Neko 2017 title button {i} (42ab58): {missing}")
        }
        scene.dirty = true;
        Ok(())
    }
}

// CMessage tips: 429283/42187f configure 15 ticks. The animation
// increments or decrements the existing timer, including mid-fade
// reversals (472077/47208d), so two strips can be visible together.
fn hover(timers: &mut [u8], focus: Option<usize>) -> bool {
    let mut dirty = false;
    for (i, t) in timers.iter_mut().enumerate() {
        let next = if focus == Some(i) {
            (*t + 1).min(15)
        } else {
            t.saturating_sub(1)
        };
        dirty |= *t != next;
        *t = next;
    }
    dirty
}

// 47212d interpolates 0..256 with integer division. 4a8c61 then
// multiplies the result by the scene's 255 and shifts by eight.
fn hint_alpha(t: u8) -> u32 {
    (u32::from(t) * 256 / 15) * 255 >> 8
}

fn scale(n: i32, width: u32) -> i32 {
    (i64::from(n) * i64::from(width) / 1280) as i32
}

impl Title {
    pub(super) fn draw(&self, layers: &mut Layers, canvas: [u32; 2]) {
        if self.enter < 30 {
            blackout(layers, canvas, self.enter, 30);
            return;
        }
        if let Some(page) = &self.data {
            if page.draw(layers, canvas, self.no_help) {
                return;
            }
        }
        if let Some(page) = &self.settings {
            if page.draw(
                layers,
                canvas,
                self.no_confirm,
                self.no_help,
                self.no_load_confirm,
            ) {
                return;
            }
        }
        layers.clear();
        let mut image = |id: u32, file: usize, rect: [i32; 4], uv: [f32; 4]| {
            layers.insert(
                id,
                json!({"id":id,"order":[90000,id],"rect":rect,"uv":uv,
                "paint":{"kind":"image","asset":self.files[file],"tint":[255,255,255,255]}}),
            );
        };
        let panel = |i: usize, x, y| {
            let [w, h] = self.sizes[i];
            [x, y, w, h].map(|n| scale(n, canvas[0]))
        };
        // 42ac71, 42b8a6, 42b930. The background image extends above
        // the visible client. d001 is the assembled logo in state 10.
        let full = [0., 0., 1., 1.];
        image(91100, 0, panel(0, 0, -661), full);
        image(91101, 1, panel(1, 199, 50), full);
        image(91102, 2, panel(2, 0, 424), full);
        for i in 0..POS.len() {
            let (art, rect, col, cols) = self.button(false, i, canvas[0]);
            // CButton +7c sets +72, selected as atlas row 4 at 4a3e8e.
            let row = if i == 2 && !self.resume_available {
                4
            } else if !self.choose && self.dialog.is_none() && self.focus == Some(i) {
                if self.launch.is_some() { 2 } else { 1 }
            } else {
                0
            };
            image(91110 + i as u32, art, rect, cell(col, cols, row));
        }
        let confirming = matches!(
            self.dialog,
            Some(Confirmation::Opening(_) | Confirmation::Prompt | Confirmation::Answer(..))
        );
        if self.choose || confirming {
            // Dialog 42d08c / 42d11a, 42d200. Both option buttons are
            // above the title and block its hit map until dismissed.
            image(91130, 6, panel(6, 0, 41), full);
            if confirming {
                let mut rect = panel(10, 387, 54);
                rect[3] = scale(self.sizes[10][1] / 8, canvas[0]);
                let row = if self.resuming { 5. } else { 7. };
                image(91131, 10, rect, [0., row / 8., 1., (row + 1.) / 8.]);
            } else {
                image(91131, 8, panel(8, 387, 54), full);
            }
            image(91132, 7, panel(7, 0, 465), full);
            for i in 0..self.positions().len() {
                let (art, rect, col, cols) = self.button(true, i, canvas[0]);
                let hover = usize::from(self.focus == Some(i));
                let row = if i == 2 {
                    2 * usize::from(if self.resuming {
                        self.no_load_confirm
                    } else {
                        self.no_confirm
                    }) + hover
                } else if hover != 0
                    && (self.launch.is_some()
                        || matches!(self.dialog, Some(Confirmation::Answer(..))))
                {
                    2
                } else {
                    hover
                };
                image(91133 + i as u32, art, rect, cell(col, cols, row));
            }
        }
        // 428ddd..428f5f: all tips at (0,666); 429144..429251
        // maps ten horizontal strips and one standalone texture.
        if !self.no_help && !self.choose && self.dialog.is_none() && self.files.len() == ART.len() {
            for (i, &t) in self.hints.iter().enumerate() {
                if t == 0 {
                    continue;
                }
                let (file, row, rows) = if i < 10 { (13, i, 10) } else { (14, 0, 1) };
                let [w, h] = self.sizes[file];
                let rect = [0, 666, w, h / rows].map(|n| scale(n, canvas[0]));
                let uv = [
                    0.,
                    row as f32 / rows as f32,
                    1.,
                    (row + 1) as f32 / rows as f32,
                ];
                let id = 91140 + i as u32;
                layers.insert(id,json!({"id":id,"order":[90000,id],"rect":rect,"uv":uv,
                    "paint":{"kind":"image","asset":self.files[file],"tint":[255,255,255,hint_alpha(t)]}}));
            }
        }
        if let Some(page) = &self.settings {
            blackout(layers, canvas, page.elapsed(), 30);
        }
        if let Some(page) = &self.data {
            blackout(layers, canvas, page.elapsed(), 30);
        }
        if let Some(Confirmation::Fade(ticks)) = self.dialog {
            blackout(layers, canvas, ticks, 60);
        }
        if let Some((_, ticks)) = self.launch {
            blackout(layers, canvas, ticks, 60);
        }
    }
}
fn cell(col: usize, cols: usize, row: usize) -> [f32; 4] {
    [
        col as f32 / cols as f32,
        row as f32 / 5.,
        (col + 1) as f32 / cols as f32,
        (row + 1) as f32 / 5.,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the local 2017 player and unpacked FLOW / cfg directories"]
    fn title_2017_original_flow_callers_config_and_exe_art_table() -> Result<()> {
        let exe = std::fs::read(std::env::var("NEKO_PLAYER_2017")?)?;
        let pe = crysirror_resource::pe::PeData::parse(&exe)?;
        let section = pe
            .sections()
            .iter()
            .find(|s| s.name.starts_with(b".rdata\0"))
            .context("missing player .rdata")?;
        let data = pe.rva_slice(section.rva, section.file_size as usize)?;
        let dispatch = pe.rva_slice(0x2ab58, 44)?;
        for (index, target) in [
            0x42a093u32,
            0x42a0c9,
            0x42a0ef,
            0x42a623,
            0x42a646,
            0x42a66c,
            0x42a692,
            0x42a6f8,
            0x42a71e,
            0x42aa9f,
            0x42ab0e,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(&dispatch[index * 4..index * 4 + 4], &target.to_le_bytes());
        }
        for asset in ContextState::return_assets(false)?
            .into_iter()
            .chain(settings::Page::new(&BTreeMap::new(), [false; 2], false).assets())
            .chain(data::Page::new(0)?.assets())
        {
            let name = asset.replace('/', "\\") + "\0";
            assert!(
                data.windows(name.len()).any(|s| s == name.as_bytes()),
                "missing {asset}"
            );
        }
        let init = std::fs::read(std::env::var("NEKO_INIT_2017")?)?;
        let chart = std::path::PathBuf::from(std::env::var("NEKO_FLOW_2017")?);
        let dir = chart.parent().context("missing chart folder")?;
        let mut counts = [0; 3];
        for main in [false, true] {
            let (path, music) = ContextState::title_config(&init, main)?;
            assert!(music.is_some());
            let script = Script::new(std::fs::read(
                dir.join(path.strip_prefix("flow/").context("invalid title entry")?),
            )?)?;
            for (&id, node) in script.nodes.iter().filter(|(_, n)| n.op == 2) {
                let mut s = State::default();
                s.neko.flow = true;
                s.pc = id;
                if node.args[0] == 0 {
                    assert!(matches!(script.step(&mut s)?, Output::NekoReturn(false)));
                    counts[0] += 1;
                } else {
                    assert!(matches!(script.step(&mut s)?, Output::NekoCredits));
                    counts[1] += 1;
                }
            }
        }
        for file in std::fs::read_dir(dir)? {
            let file = file?;
            if !file.file_name().to_string_lossy().starts_with("pv_") {
                continue;
            }
            let script = Script::new(std::fs::read(file.path())?)?;
            for (&id, _) in script.nodes.iter().filter(|(_, n)| n.op == 22) {
                let mut s = State::default();
                s.neko.flow = true;
                s.neko.play_view = true;
                s.pc = id;
                assert!(matches!(script.step(&mut s)?, Output::Frame));
                assert!(matches!(
                    s.neko.flags.modal,
                    Some(Modal::Return { view: true, .. })
                ));
                counts[2] += 1;
            }
        }
        assert_eq!(counts, [11, 1, 31]);
        Ok(())
    }
}
