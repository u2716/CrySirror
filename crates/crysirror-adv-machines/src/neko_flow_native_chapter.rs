// SPDX-License-Identifier: MPL-2.0
//! ADVScript2 (2007) scene 3. This is an outer scene, not an SCR opcode.
use super::*;

// Match the same compiled layout as the switch block. Take the actual
// literals from its constructor and reject changed geometry or timing.
pub(super) fn images(
    text: &[u8],
    case2: usize,
    episode: u32,
    string: &impl Fn(u32) -> Option<String>,
) -> Option<[String; 3]> {
    let init = case2.checked_sub(0x61d546 - 0x61be00)?;
    let setup = text.get(init..)?.get(..0x88)?;
    let rel = |p: usize| {
        if *text.get(p)? != 0xe8 {
            return None;
        }
        (p + 5).checked_add_signed(word(text, p + 1).ok()? as i32 as isize)
    };
    let names = text.get(rel(init + 0x83)?..)?.get(..0x80)?;
    let tick = text.get(init.checked_sub(0x2e0)?..init)?;
    let draw = text.get(init.checked_sub(0x590)?..init)?;
    if setup[0x1a..=0x20] != [0x6a, 17, 0x8b, 0xf1, 0x33, 0xdb, 0x68]
        || names[0x18..0x26]
            != [
                0x8b, 0x46, 8, 0x8b, 0x40, 0x6c, 0x57, 0x8d, 0x3c, 0, 0x8d, 0x47, 0xff, 0x50,
            ]
        || names[0x2a] != 0x68
        || names[0x71] != 0x57
        || names[0x76] != 0x68
        || word(tick, 0x20).ok()? != 30
        || tick[0x5b..0x5d] != [0x6a, 0xc4]
        || word(tick, 0x66).ok()? != 500
        || tick[0x101] != 20
        || word(tick, 0x16b).ok()? != 500
        || tick[0x29a..0x2a3] != [0x6a, 1, 0xc7, 0x47, 0x68, 1, 0, 0, 0]
        || tick[0x2ab..0x2af] != [0x6a, 60, 0x6a, 1]
        || rel(init - 0x2e0 + 0x2a3)? != rel(case2 + 12)?
        || rel(init - 0x2e0 + 0x2af)? != rel(case2 + 0x1c)?
        || word(draw, 0x3c).ok()? != 416f32.to_bits()
        || word(draw, 0x41).ok()? != 8f32.to_bits()
        || word(draw, 0x57).ok()? != 432f32.to_bits()
        || word(draw, 0x5c).ok()? != 176f32.to_bits()
    {
        return None;
    }
    let bmp = |name: String| {
        let path = name.replace('\\', "/");
        let lower = path.to_ascii_lowercase();
        if !lower.starts_with("obj/") || !lower.ends_with(".bmp") {
            return None;
        }
        VfsPath::new(Mount::Asset, &path).ok()?;
        Some(path)
    };
    let title = |p, number: u32| {
        let template = string(word(names, p).ok()?)?;
        let (left, right) = template.split_once("%03d")?;
        if left.contains('%') || right.contains('%') {
            return None;
        }
        bmp(format!("{left}{number:03}{right}"))
    };
    Some([
        bmp(string(word(setup, 0x21).ok()?)?)?,
        title(0x2b, episode * 2 - 1)?,
        title(0x77, episode * 2)?,
    ])
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Chapter {
    // The native flag table at +2a8 is independent of 2017 FLOW flags.
    pub(super) flag_200: bool,
    #[serde(default)]
    pub(super) unlocked: [bool; 5],
    #[serde(default)]
    pub(super) reveal: u32,
    // Player-wide route completion slots. A new profile has no clears.
    // Kept separate from the current run's per-choice flag bank.
    #[serde(default)]
    pub(super) clears: [bool; 5],
    // +1d8c is written by 322 but excluded from the replay tests.
    #[serde(default)]
    pub(super) extra_clear: bool,
    #[serde(default)]
    pub(super) progress: [bool; 5],
    #[serde(default)]
    pub(super) label: Option<episodes::Label>,
    #[serde(default)]
    pub(super) flags: BTreeMap<u32, i32>,
    #[serde(default)]
    pub(super) stage: Stage,
    #[serde(default)]
    pub(super) music_history: std::collections::BTreeSet<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) enum Stage {
    #[default]
    Idle,
    Pending,
    Selecting(choice::Layout),
    Choice(choice::Choice),
    Showing {
        images: [String; 3],
        sizes: [[i32; 2]; 3],
        frame: u32,
        exit: Option<u32>,
    },
    Done,
    Exit(u32),
    Credits(roll::Roll),
    Intro(Box<returning::Intro>),
    Menu(Box<menu::Menu>),
}

impl Chapter {
    pub(crate) fn music_active(&self) -> bool {
        matches!(&self.stage,Stage::Menu(m) if m.music_active())
    }
    pub(crate) fn music_ended(&mut self) {
        if let Stage::Menu(m) = &mut self.stage {
            m.music_ended();
        }
    }
    pub(crate) fn heard(&mut self, name: &str) {
        if let Stage::Menu(m) = &mut self.stage {
            m.heard(name);
        }
        self.music_history.insert(name.replace('\\', "/"));
    }
    pub(super) fn has_clear(&self) -> bool {
        self.clears.iter().any(|v| *v)
    }
    pub(super) fn credits(&mut self, assets: &roll::Assets) -> Result<Option<Output>> {
        if matches!(self.stage, Stage::Idle) {
            self.stage = Stage::Credits(roll::Roll::start(assets)?);
        }
        let Stage::Credits(active) = &mut self.stage else {
            anyhow::bail!("overlapping Neko scene 4")
        };
        let result = active.step()?;
        if result.is_none() {
            self.resume();
        }
        Ok(result)
    }
    pub(super) fn finale(&mut self, scene: &mut Scene) -> Result<Output> {
        // 620159, 620172 and 620186 really issue group 0,1,1.
        // 4A4AD0 applies a millisecond fade to each member of that group.
        match self.stage {
            Stage::Idle => {
                self.stage = Stage::Exit(0);
                Ok(Output::StopGroup(256, 1000))
            }
            Stage::Exit(t @ 0..=1) => {
                self.stage = Stage::Exit(t + 1);
                Ok(Output::StopGroup(768, 1000))
            }
            Stage::Exit(2) => {
                // 405860 zeros the local +2a8 flag bank via 405928.
                // The application profile at +1c00 and +1d88 survives.
                self.flags.clear();
                self.stage = Stage::Exit(3);
                scene.dirty = true;
                Ok(Output::Frame)
            }
            Stage::Exit(63) => {
                anyhow::bail!("Neko scene 16 requires the mounted application scene 3 destination")
            }
            _ => anyhow::bail!("invalid Neko ending phase"),
        }
    }
    pub(super) fn request(&mut self) -> Result<()> {
        ensure!(
            matches!(self.stage, Stage::Idle),
            "Neko chapter reentered before exit"
        );
        self.flag_200 = true;
        self.stage = Stage::Pending;
        Ok(())
    }
    pub(super) fn finished(&self) -> bool {
        matches!(self.stage, Stage::Done)
    }
    pub(super) fn resume(&mut self) {
        self.stage = Stage::Idle;
    }
    pub(super) fn select(
        &mut self,
        branch: &choice::Branch,
        script: &mut Option<String>,
        pc: &mut u32,
        scene: &mut Scene,
    ) -> Result<Output> {
        if let Stage::Choice(menu) = &self.stage {
            let i = menu
                .result()
                .context("Neko selection reentered before confirmation")?;
            ensure!(i < 2, "invalid Neko selection");
            branch.effects[i].apply(&mut self.flags);
            *script = Some(branch.scripts[i].clone());
            *pc = 0;
            self.resume();
            scene.dirty = true;
            return Ok(Output::EnterScript);
        }
        ensure!(
            matches!(self.stage, Stage::Idle),
            "Neko choice overlaps chapter"
        );
        let layout = branch
            .layout
            .as_ref()
            .context("missing Neko selection settings")?;
        self.stage = Stage::Selecting(layout.clone());
        scene.dirty = true;
        Ok(Output::NekoChapter([
            layout.plate.clone(),
            branch.buttons[0].clone(),
            branch.buttons[1].clone(),
        ]))
    }
    pub(crate) fn bind(&mut self, images: [String; 3], sizes: [[i32; 2]; 3]) -> Result<()> {
        if let Stage::Selecting(layout) = &self.stage {
            ensure!(
                Self::assets_valid(&images, &sizes),
                "invalid Neko selection images"
            );
            self.stage = Stage::Choice(choice::Choice::new(layout.clone(), images, sizes)?);
            return Ok(());
        }
        ensure!(
            matches!(self.stage, Stage::Pending),
            "unexpected Neko chapter assets"
        );
        ensure!(
            Self::assets_valid(&images, &sizes),
            "invalid Neko chapter assets"
        );
        self.stage = Stage::Showing {
            images,
            sizes,
            frame: 0,
            exit: None,
        };
        Ok(())
    }
    pub(super) fn assets_valid(images: &[String; 3], sizes: &[[i32; 2]; 3]) -> bool {
        images
            .iter()
            .all(|p| !p.is_empty() && VfsPath::new(Mount::Asset, p).is_ok())
            && sizes.iter().flatten().all(|x| (1..=16384).contains(x))
    }
    pub(crate) fn valid(&self) -> bool {
        if self.reveal > 30 || self.label.as_ref().is_some_and(|l| !l.valid()) {
            return false;
        }
        match &self.stage {
            Stage::Idle => true,
            Stage::Intro(i) => i.valid(),
            Stage::Menu(m) => m.valid(),
            Stage::Credits(active) => active.valid(),
            Stage::Exit(t) => *t <= 63,
            Stage::Done => self.flag_200,
            Stage::Pending | Stage::Selecting(_) => false,
            Stage::Choice(menu) => menu.valid(),
            Stage::Showing {
                images,
                sizes,
                frame,
                exit,
            } => {
                self.flag_200
                    && Self::assets_valid(images, sizes)
                    && *frame <= 611
                    && exit.is_none_or(|e| *frame > 111 && e <= 60)
                    && (*frame < 611 || exit.is_some())
            }
        }
    }
    pub(crate) fn tick(&mut self, scene: &mut Scene, f: &InputFrame, keys: u64) -> bool {
        if self.reveal > 0 {
            self.reveal -= 1;
            scene.dirty = true;
        }
        if let Stage::Intro(i) = &mut self.stage {
            return i.tick(scene, keys, &mut self.progress, &mut self.unlocked);
        }
        if let Stage::Menu(m) = &mut self.stage {
            return m.tick(scene, f, keys);
        }
        if let Stage::Credits(active) = &mut self.stage {
            return active.tick(scene);
        }
        if let Stage::Exit(t) = &mut self.stage {
            if *t < 3 || *t == 63 {
                return true;
            }
            *t += 1;
            scene.dirty = true;
            return false;
        }
        if let Stage::Choice(menu) = &mut self.stage {
            return menu.tick(scene, f, keys);
        }
        let Stage::Showing { frame, exit, .. } = &mut self.stage else {
            return !matches!(self.stage, Stage::Pending | Stage::Selecting(_));
        };
        scene.dirty = true;
        // 4ECDBD updates both scenes during transition. The first 60 ticks
        // overlap the 30-tick delay and slide. 406340 gates the return to
        // the sequencer on completion of the outbound 60-tick transition.
        if let Some(t) = exit {
            if *t == 60 {
                self.stage = Stage::Done;
                return true;
            }
            *t += 1;
        } else {
            *frame += 1;
            // 61BB20: 30 wait + 1 initialization + 60 slide + 20 stagger.
            // Inputs are sampled only by state 4, never latched on entry.
            let edges = buttons::MOUSE_LEFT
                | buttons::MOUSE_RIGHT
                | buttons::SPACE
                | buttons::ENTER
                | buttons::ESCAPE;
            if *frame > 111
                && (*frame == 611 || keys & edges != 0 || f.buttons_down & buttons::CTRL != 0)
            {
                *exit = Some(0);
            }
        }
        false
    }
    pub(crate) fn draw(&self, layers: &mut Layers, canvas: [u32; 2]) {
        self.draw_scene(layers, canvas);
        if self.reveal > 0 {
            blackout(layers, canvas, self.reveal, 30);
        }
    }
    fn draw_scene(&self, layers: &mut Layers, canvas: [u32; 2]) {
        if let Stage::Intro(i) = &self.stage {
            return i.draw(layers, canvas, &self.progress, &self.unlocked);
        }
        if let Stage::Menu(m) = &self.stage {
            return m.draw(layers, canvas);
        }
        if let Stage::Credits(active) = &self.stage {
            return active.draw(layers, canvas);
        }
        if let Stage::Exit(t) = self.stage
            && t >= 3
        {
            blackout(layers, canvas, t - 3, 60);
            return;
        }
        if let Some(label) = &self.label {
            label.draw(layers);
        }
        if let Stage::Choice(menu) = &self.stage {
            return menu.draw(layers, canvas);
        }
        let Stage::Showing {
            images,
            sizes,
            frame,
            exit,
        } = &self.stage
        else {
            return;
        };
        layers.clear();
        // 61B870 uses the native bitmap dimensions; 420A00 / 420A90
        // square the remaining motion time. 4209C0 uses integer alpha.
        for (i, (x, y, delay)) in [(0, 0, 0), (8, 416, 31), (176, 432, 51)]
            .into_iter()
            .enumerate()
        {
            let t = if i == 0 {
                60
            } else {
                frame.saturating_sub(delay).min(60)
            };
            if t == 0 {
                continue;
            }
            let x = x + 500 * (60 - t) * (60 - t) / 3600;
            let alpha = 255 * t / 60;
            let [w, h] = sizes[i];
            let id = 92500 + i as u32;
            layers.insert(
                id,
                json!({"id":id,"order":[9000,id],"rect":[x,y,w,h],
                "paint":{"kind":"image","asset":images[i],"tint":[255,255,255,alpha]}}),
            );
        }
        if let Some(t) = exit {
            blackout(layers, canvas, *t, 60);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin() -> Result<State> {
        let mut s = State::default();
        let route = Route::Card(
            ["obj/p.bmp".into(), "obj/a.bmp".into(), "obj/b.bmp".into()],
            "scr/next.txt".into(),
        );
        let Output::NekoChapter(names) = route.finish(&mut s)? else {
            panic!("missing card request")
        };
        assert!(s.neko.chapter.flag_200);
        assert!(!s.neko.chapter.valid());
        assert!(s.neko.chapter.bind(names.clone(), [[0, 0]; 3]).is_err());
        s.neko
            .chapter
            .bind(names, [[800, 600], [400, 48], [300, 80]])?;
        assert!(s.neko.chapter.valid());
        assert!(route.finish(&mut s).is_err());
        Ok(s)
    }
    fn draw(s: &State) -> Layers {
        let mut layers = Layers::new();
        s.neko.chapter.draw(&mut layers, [800, 600]);
        layers
    }
    fn ticks(s: &mut State, n: usize, keys: u64) {
        for _ in 0..n {
            assert!(
                !s.neko
                    .chapter
                    .tick(&mut s.scene, &InputFrame::default(), keys)
            );
        }
    }
    #[test]
    fn card_staggered_motion_and_skip_resume_exactly_once() -> Result<()> {
        let mut s = begin()?;
        ticks(&mut s, 51, buttons::ENTER);
        let layers = draw(&s);
        assert_eq!(layers[&92500]["paint"]["asset"], "obj/p.bmp");
        assert_eq!(layers[&92501]["rect"], json!([230, 416, 400, 48]));
        assert!(!layers.contains_key(&92502));
        s.neko.chapter = serde_json::from_slice(&serde_json::to_vec(&s.neko.chapter)?)?;
        ticks(&mut s, 10, buttons::ENTER);
        let layers = draw(&s);
        assert_eq!(layers[&92501]["rect"][0], 133);
        assert_eq!(layers[&92501]["paint"]["tint"][3], 127);
        assert_eq!(layers[&92502]["rect"][0], 523);
        assert_eq!(layers[&92502]["paint"]["tint"][3], 42);
        ticks(&mut s, 50, buttons::MOUSE_LEFT);
        let layers = draw(&s);
        assert_eq!(layers[&92501]["rect"][0], 8);
        assert_eq!(layers[&92502]["rect"], json!([176, 432, 300, 80]));
        assert!(!layers.contains_key(&91010));
        ticks(&mut s, 1, buttons::MOUSE_RIGHT);
        ticks(&mut s, 30, 0);
        assert_eq!(draw(&s)[&91010]["paint"]["color"][3], 127);
        ticks(&mut s, 30, 0);
        assert_eq!(draw(&s)[&91010]["paint"]["color"][3], 255);
        assert!(s.neko.chapter.tick(&mut s.scene, &InputFrame::default(), 0));
        let route = Route::Card(Default::default(), "scr/next.txt".into());
        assert!(matches!(route.finish(&mut s)?, Output::EnterScript));
        assert_eq!(s.neko.script.as_deref(), Some("scr/next.txt"));
        assert!(s.neko.stack.is_empty());
        assert_eq!(s.scene.backdrop, Some([0, 0, 0, 255]));
        assert!(draw(&s).is_empty());
        Ok(())
    }
    #[test]
    fn card_hold_times_out_or_accepts_held_control() -> Result<()> {
        let mut s = begin()?;
        ticks(&mut s, 610, 0);
        assert!(!draw(&s).contains_key(&91010));
        ticks(&mut s, 1, 0);
        assert!(draw(&s).contains_key(&91010));
        let mut s = begin()?;
        ticks(&mut s, 111, 0);
        let input = InputFrame {
            buttons_down: buttons::CTRL,
            ..Default::default()
        };
        assert!(!s.neko.chapter.tick(&mut s.scene, &input, 0));
        assert!(draw(&s).contains_key(&91010));
        Ok(())
    }
}
