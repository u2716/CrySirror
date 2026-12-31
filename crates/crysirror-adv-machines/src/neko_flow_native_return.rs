// SPDX-License-Identifier: MPL-2.0
//! 2007 application scenes 16 -> 3 -> 4 -> 14 -> 13. The application
//! dispatcher at 401680 is independent of the nested story dispatcher.
use super::*;
use chapter::Stage;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Intro {
    paths: [String; 9],
    sizes: [[i32; 2]; 9],
    music: String,
    confirm: String,
    play_confirm: bool,
    fade_in: u32,
    phase: u8,
    frame: u32,
    prompt: i32,
}
impl Intro {
    fn read(pe: &PeData<'_>) -> Result<Self> {
        let at = |va: u32, n: usize| pe.va_slice(u64::from(va), n);
        let value = |va| word(at(va, 4)?, 0);
        // Factory 401680 case 16 -> 401AC0. Its init is a bare RET;
        // draw clears black, update waits for the pending transition.
        ensure!(
            at(0x4016a7, 3)? == [0xff, 0x24, 0x8d]
                && value(0x4016aa)? == 0x401980
                && value(0x401980 + 4 * 16)? == 0x401935
                && at(0x401943, 5)? == [0xe8, 0x78, 1, 0, 0]
                && value(0x401ad0)? == 0x65e93c
                && value(0x65e940)? == 0x403e20
                && value(0x65e944)? == 0x403df0
                && value(0x403e00)? == 0xff000000
                && at(0x403e3e, 2)? == [0x6a, 3]
                && at(0x403e4b, 4)? == [0x6a, 30, 0x6a, 1],
            "unrecognized Neko application scene 16"
        );
        ensure!(
            value(0x401980 + 4 * 3)? == 0x401722
                && value(0x405543)? == 0x65e768
                && value(0x65e768)? == 0x6264a0
                && value(0x65e76c)? == 0x626040
                && value(0x65e770)? == 0x625bf0
                && at(0x6261b1, 2)? == [0x6a, 90]
                && at(0x626282, 2)? == [0x6a, 0xc4]
                && at(0x62635f, 2)? == [0x6a, 30]
                && at(0x6263e3, 2)? == [0x6a, 4]
                && value(0x626574)? == 1000,
            "unrecognized Neko title introduction"
        );
        ensure!(
            value(0x401980 + 4 * 14)? == 0x40190b
                && value(0x65e6c4)? == 0x403eb0
                && at(0x403ece, 2)? == [0x6a, 13]
                && at(0x403edb, 4)? == [0x6a, 30, 0x6a, 1]
                && at(0x624a07, 3)? == [0x89, 0x5e, 0x60]
                && at(0x6248f5, 7)? == [0xc7, 0x46, 0x60, 2, 0, 0, 0]
                && value(0x61d58f)? == 0x1c00,
            "unrecognized Neko application restart"
        );
        let literal = |address| -> Result<String> {
            ensure!(at(address, 1)? == [0x68], "missing title path operand");
            let s = at(value(address + 1)?, 260)?;
            let n = s
                .iter()
                .position(|&v| v == 0)
                .context("unterminated Neko title path")?;
            Ok(sjis(&s[..n])?.replace('\\', "/"))
        };
        let mut paths: [String; 9] = Default::default();
        for (i, p) in [
            0x626585, 0x6265d9, 0x626630, 0x626687, 0x6266de, 0x626735, 0x62678c, 0x62683a,
            0x6267e3,
        ]
        .into_iter()
        .enumerate()
        {
            paths[i] = choice::bmp(literal(p)?).context("unexpected title image")?;
        }
        let music = literal(0x6264c2)?;
        ensure!(
            music.starts_with("bgm/") && music.ends_with(".ogg"),
            "invalid title music"
        );
        VfsPath::new(Mount::Asset, &music)?;
        let confirm = literal(0x636d5c)?;
        ensure!(
            confirm.starts_with("sys/") && confirm.ends_with(".ogg"),
            "invalid title confirmation sound"
        );
        VfsPath::new(Mount::Asset, &confirm)?;
        Ok(Self {
            confirm,
            play_confirm: false,
            paths,
            sizes: [[0; 2]; 9],
            music,
            fade_in: 30,
            phase: 0,
            frame: 0,
            prompt: 0,
        })
    }
    fn load(pe: &PeData<'_>, fs: &dyn ClientStorage) -> Result<Self> {
        let mut intro = Self::read(pe)?;
        for (path, size) in intro.paths.iter_mut().zip(&mut intro.sizes) {
            if !fs.exists(&VfsPath::new(Mount::Asset, &*path)?) {
                *path = format!("__neko/{path}");
            }
            *size = crate::neko::size(fs, path)?;
            *path = ContextState::flow_image(fs, std::mem::take(path))?;
        }
        ensure!(intro.valid(), "invalid Neko title intro assets");
        Ok(intro)
    }
    pub(super) fn valid(&self) -> bool {
        VfsPath::new(Mount::Asset, &self.confirm).is_ok()
            && (!self.play_confirm || self.phase == 7)
            && self.fade_in <= 30
            && (self.phase == 0 || self.fade_in == 0)
            && (-255..=768).contains(&self.prompt)
            && match self.phase {
                0 | 2 | 4 | 6 | 7 | 8 | 100 => self.frame == 0,
                3 => self.frame < 60,
                5 => self.frame < 30,
                101 => self.frame < 90,
                _ => false,
            }
            && self
                .paths
                .iter()
                .all(|s| VfsPath::new(Mount::Asset, s).is_ok())
            && self.sizes.iter().flatten().all(|x| (1..=16384).contains(x))
            && VfsPath::new(Mount::Asset, &self.music).is_ok()
    }
    fn phase(&mut self, n: u8) {
        self.phase = n;
        self.frame = 0;
    }
    pub(super) fn tick(
        &mut self,
        scene: &mut Scene,
        keys: u64,
        progress: &mut [bool; 5],
        unlocked: &mut [bool; 5],
    ) -> bool {
        scene.dirty = true;
        if self.fade_in > 0 {
            self.fade_in -= 1;
            return false;
        }
        // 636E9E maps actions 0,1 to mouse L/R and Space/Return/Esc.
        // Only 4..6 accept them. 62608E falls through into state 7.
        let skip = buttons::MOUSE_LEFT
            | buttons::MOUSE_RIGHT
            | buttons::SPACE
            | buttons::ENTER
            | buttons::ESCAPE;
        if (4..=6).contains(&self.phase) && keys & skip != 0 {
            self.phase(7);
            self.prompt = 255;
            self.play_confirm = true;
        }
        match self.phase {
            0 => {
                for (pending, done) in progress.iter_mut().zip(unlocked.iter()) {
                    *pending &= !*done;
                }
                self.phase(if progress.contains(&true) { 100 } else { 2 });
            }
            100 => self.phase(101),
            101 => {
                self.frame += 1;
                if self.frame == 90 {
                    // 6261F1..626271: the five pending bits are consumed
                    // only at completion, independent of the clear bank.
                    for (pending, done) in progress.iter_mut().zip(unlocked) {
                        *done |= std::mem::take(pending);
                    }
                    self.phase(2);
                }
            }
            2 => self.phase(3),
            3 => {
                self.frame += 1;
                if self.frame == 60 {
                    self.phase(4);
                }
            }
            4 => {
                self.prompt = 0;
                self.phase(5);
            }
            5 | 6 => {
                if self.phase == 5 {
                    self.frame += 1;
                    if self.frame == 30 {
                        self.phase(6);
                    }
                }
                self.prompt += 6;
                if self.prompt > 768 {
                    self.prompt -= 1024;
                }
            }
            7 => {
                self.prompt = (self.prompt - 12).max(0);
                if self.prompt == 0 {
                    self.phase(8);
                }
            }
            8 => return true,
            _ => unreachable!("validated title phase"),
        }
        self.play_confirm
    }
    pub(super) fn draw(
        &self,
        layers: &mut Layers,
        canvas: [u32; 2],
        progress: &[bool; 5],
        unlocked: &[bool; 5],
    ) {
        layers.clear();
        let mut draw = |i: usize, x: i32, y: i32, alpha: u32, scale: f32| {
            if alpha == 0 || scale.abs() < 1e-6 {
                return;
            }
            let id = 92600 + i as u32;
            let [w, h] = self.sizes[i];
            let mut layer = json!({"id":id,"order":[9000,id],"rect":[x,y,w,h],
                "paint":{"kind":"image","asset":self.paths[i],"tint":[255,255,255,alpha]}});
            if scale != 1.0 {
                let width = w as f32 * scale.abs();
                layer["rect"] = json!([x as f32 + (w as f32 - width) * 0.5, y, width, h]);
                if scale < 0.0 {
                    layer["uv"] = json!([1., 0., 0., 1.]);
                }
            }
            layers.insert(id, layer);
        };
        draw(0, 0, 0, 255, 1.);
        for (i, (x, y)) in [(552, 368), (656, 24), (752, 48), (328, 456), (504, 232)]
            .into_iter()
            .enumerate()
        {
            let a = if unlocked[i] {
                255
            } else if progress[i] && self.phase == 101 {
                255 * self.frame / 90
            } else {
                0
            };
            draw(i + 1, x, y, a, 1.);
        }
        if self.phase == 3 {
            // 62627C starts a negative-duration quadratic tween to 2048.
            // 6262EE scales by PI/512; 625E0D rotates about bitmap centre.
            let turns = (2048 - 2048 * (60 - self.frame).pow(2) / 3600) as f32 / 512.;
            let yaw = if turns > 0.5 && turns <= 1.5 {
                turns - 1.
            } else {
                turns
            };
            draw(
                6,
                112,
                24,
                255 * self.frame / 60,
                (yaw * std::f32::consts::PI).cos(),
            );
        } else if (4..=8).contains(&self.phase) {
            draw(6, 112, 24, 255, 1.);
            if self.phase >= 5 {
                draw(
                    7,
                    0,
                    568,
                    if self.phase == 5 {
                        255 * self.frame / 30
                    } else {
                        255
                    },
                    1.,
                );
                draw(8, 40, 264, self.prompt.unsigned_abs().min(255), 1.);
            }
        }
        if self.fade_in > 0 {
            blackout(layers, canvas, self.fade_in, 30);
        }
    }
}

// Asset preparation is done by the existing script worker. A missing title
// resource must not interrupt the last PlayScript or suppress its clear.
#[derive(Clone)]
pub(crate) struct Destination {
    intro: std::result::Result<Intro, String>,
    menu: std::result::Result<menu::Menu, String>,
    opening: String,
    chapter: [String; 3],
    script: String,
}
impl Destination {
    pub(super) fn load(pe: &PeData<'_>, fs: &dyn ClientStorage, plan: &Plan) -> Option<Self> {
        let card = plan.chapter.as_ref()?;
        Some(Self {
            intro: Intro::load(pe, fs).map_err(|e| format!("{e:#}")),
            menu: menu::Menu::load(fs, pe).map_err(|e| format!("{e:#}")),
            opening: plan.opening[0].clone(),
            chapter: card.images.clone(),
            script: card.scripts[0].clone(),
        })
    }
    fn restart(&self, s: &mut State, case: usize) -> Result<Output> {
        // 6249C0 and 6248B0 both reset the script controller (405860).
        // 403EB0 transitions from black to scene 13 in 30 ticks.
        ensure!(matches!(case, 0 | 2), "unknown Neko new game entry {case}");
        s.neko.chapter.resume();
        s.neko.chapter.flags.clear();
        s.neko.chapter.label = None;
        s.neko.chapter.reveal = 30;
        s.neko.stack.clear();
        s.scene = Scene::default();
        s.scene.backdrop = Some([0, 0, 0, 255]);
        s.scene.dirty = true;
        if case == 0 {
            Route::Next(self.opening.clone()).finish(s)
        } else {
            Route::Card(self.chapter.clone(), self.script.clone()).finish(s)
        }
    }
    pub(super) fn finish(&self, s: &mut State, ending: &Route) -> Result<Output> {
        let chapter = &mut s.neko.chapter;
        if matches!(&chapter.stage, Stage::Menu(m) if m.to_intro())
            || matches!(&chapter.stage, Stage::Exit(63))
        {
            let intro = self
                .intro
                .as_ref()
                .map_err(|e| anyhow::anyhow!("Neko application scene 3: {e}"))?
                .clone();
            let bgm = intro.music.clone();
            for (pending, done) in chapter.progress.iter_mut().zip(chapter.unlocked) {
                *pending &= !done;
            }
            chapter.stage = Stage::Intro(Box::new(intro));
            chapter.label = None;
            s.neko.actions.clear(false);
            s.neko.actions.clear(true);
            s.neko.fx.clear_scene();
            s.neko.sand = None;
            s.scene = Scene::default();
            s.scene.backdrop = Some([0, 0, 0, 255]);
            s.scene.dirty = true;
            return Ok(Output::Sound(0, bgm, true, 100, 0, 1000));
        }
        match &mut chapter.stage {
            Stage::Intro(intro) => {
                // 626097 calls the same +2DC44 system voice as menu OK.
                if std::mem::take(&mut intro.play_confirm) {
                    return Ok(Output::Sound(
                        0x40000,
                        intro.confirm.clone(),
                        false,
                        50,
                        0,
                        0,
                    ));
                }
                if intro.phase == 8 {
                    let mut menu = self
                        .menu
                        .as_ref()
                        .map_err(|e| anyhow::anyhow!("Neko application scene 4: {e}"))?
                        .clone();
                    menu.unlock(chapter.unlocked, chapter.flag_200);
                    for track in &chapter.music_history {
                        menu.heard(track);
                    }
                    chapter.stage = Stage::Menu(Box::new(menu));
                }
                Ok(Output::Frame)
            }
            Stage::Menu(menu) => {
                if menu.quit() {
                    s.halted = true;
                    return Ok(Output::Continue);
                }
                if let Some(case) = menu.start_case() {
                    return self.restart(s, case);
                }
                menu.finish()
            }
            Stage::Done => Route::Card(self.chapter.clone(), self.script.clone()).finish(s),
            _ => ending.finish(s),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn destination() -> Destination {
        Destination {
            intro: Ok(Intro {
                paths: std::array::from_fn(|i| format!("obj/b_{i}.bmp")),
                sizes: [[100, 50]; 9],
                music: "bgm/test.ogg".to_owned(),
                confirm: "sys/ok.ogg".to_owned(),
                play_confirm: false,
                fade_in: 30,
                phase: 0,
                frame: 0,
                prompt: 0,
            }),
            menu: Err("fixture has no menu".into()),
            opening: "scr/first.txt".into(),
            chapter: [
                "obj/bg.bmp".into(),
                "obj/ch.bmp".into(),
                "obj/number.bmp".into(),
            ],
            script: "scr/chapter.txt".into(),
        }
    }
    fn advance(s: &mut State, frames: usize, keys: u64) {
        for _ in 0..frames {
            assert!(
                !s.neko
                    .chapter
                    .tick(&mut s.scene, &InputFrame::default(), keys)
            );
            assert!(s.neko.chapter.valid());
        }
    }
    #[test]
    fn black_bridge_consumes_pending_unlock_only_after_90_ticks() -> Result<()> {
        let mut s = State::default();
        let target = destination();
        let route = Route::Clear(2, 4);
        s.neko.chapter.flags.insert(401, 42);
        for _ in 0..3 {
            assert!(matches!(
                target.finish(&mut s, &route)?,
                Output::StopGroup(..)
            ));
        }
        assert!(matches!(target.finish(&mut s, &route)?, Output::Frame));
        assert!(s.neko.chapter.flags.is_empty());
        advance(&mut s, 60, buttons::ENTER);
        let mut layers = Layers::new();
        s.neko.chapter.draw(&mut layers, [800, 600]);
        assert_eq!(layers[&91010]["paint"]["color"][3], 255);
        assert!(matches!(
            target.finish(&mut s, &route)?,
            Output::Sound(0, _, true, 100, 0, 1000)
        ));
        assert!(matches!(target.finish(&mut s, &route)?, Output::Frame));
        advance(&mut s, 30 + 2 + 45, buttons::ENTER);
        assert!(!s.neko.chapter.unlocked[4]);
        assert!(s.neko.chapter.progress[4]);
        s.neko.chapter.draw(&mut layers, [800, 600]);
        assert_eq!(layers[&92605]["rect"], json!([504, 232, 100, 50]));
        assert_eq!(layers[&92605]["paint"]["tint"][3], 127);
        s.neko.chapter = serde_json::from_slice(&serde_json::to_vec(&s.neko.chapter)?)?;
        advance(&mut s, 45, buttons::SPACE);
        assert!(s.neko.chapter.unlocked[4]);
        assert!(!s.neko.chapter.progress[4]);
        advance(&mut s, 61, buttons::ENTER);
        s.neko.chapter.draw(&mut layers, [800, 600]);
        assert_eq!(layers[&92606]["rect"], json!([112, 24, 100, 50]));
        assert!(
            s.neko
                .chapter
                .tick(&mut s.scene, &InputFrame::default(), buttons::ENTER)
        );
        assert!(
            matches!(target.finish(&mut s,&route)?,Output::Sound(0x40000,ref name,false,50,0,0) if name=="sys/ok.ogg")
        );
        assert!(matches!(target.finish(&mut s, &route)?, Output::Frame));
        advance(&mut s, 21, buttons::ENTER);
        assert!(s.neko.chapter.tick(&mut s.scene, &InputFrame::default(), 0));
        assert!(target.finish(&mut s, &route).is_err());
        Ok(())
    }
    #[test]
    fn replay_skips_duplicate_reward_and_both_new_game_entries_keep_profile() -> Result<()> {
        let mut s = State::default();
        let target = destination();
        s.neko.chapter.unlocked[0] = true;
        s.neko.chapter.clears[0] = true;
        s.neko.chapter.progress[0] = true;
        s.neko.chapter.stage = Stage::Exit(63);
        target.finish(&mut s, &Route::Finale)?;
        advance(&mut s, 31, 0);
        assert!(!s.neko.chapter.progress[0]);
        assert!(matches!(&s.neko.chapter.stage,Stage::Intro(i) if i.phase==2));
        advance(&mut s, 61 + 31, 0);
        let mut layers = Layers::new();
        s.neko.chapter.draw(&mut layers, [800, 600]);
        assert_eq!(layers[&92608]["paint"]["tint"][3], 180);
        assert_eq!(layers[&92607]["rect"], json!([0, 568, 100, 50]));
        assert!(target.restart(&mut s, 1).is_err());
        assert!(matches!(target.restart(&mut s, 0)?, Output::EnterScript));
        assert_eq!(s.neko.script.as_deref(), Some("scr/first.txt"));
        let Output::NekoChapter(names) = target.restart(&mut s, 2)? else {
            panic!("expected chapter")
        };
        assert_eq!(names, target.chapter);
        assert!(s.neko.chapter.unlocked[0] && s.neko.chapter.clears[0]);
        Ok(())
    }
    #[test]
    fn ending_reaches_menu_and_clicks_through_both_start_choices() -> Result<()> {
        for (y, skip) in [(296, false), (320, true)] {
            let mut s = State::default();
            let mut target = destination();
            target.menu = Ok(menu::tests::fixture());
            let route = Route::Return(Box::new(target), Box::new(Route::Finale));
            s.neko.chapter.flag_200 = true;
            for _ in 0..4 {
                route.finish(&mut s)?;
            }
            advance(&mut s, 60, 0);
            assert!(matches!(route.finish(&mut s)?, Output::Sound(0, ..)));
            advance(&mut s, 30 + 1 + 61, buttons::ENTER);
            assert!(
                s.neko
                    .chapter
                    .tick(&mut s.scene, &InputFrame::default(), buttons::ENTER)
            );
            assert!(matches!(route.finish(&mut s)?, Output::Sound(0x40000, ..)));
            assert!(matches!(route.finish(&mut s)?, Output::Frame));
            advance(&mut s, 21, buttons::ENTER);
            assert!(s.neko.chapter.tick(&mut s.scene, &InputFrame::default(), 0));
            assert!(matches!(route.finish(&mut s)?, Output::Frame));
            advance(&mut s, 56, 0);
            let mut fade = false;
            for (x, y) in [(112, 272), (128, y)] {
                let input = InputFrame {
                    pointer_x: x,
                    pointer_y: y,
                    ..InputFrame::default()
                };
                assert!(
                    s.neko
                        .chapter
                        .tick(&mut s.scene, &input, buttons::MOUSE_LEFT)
                );
                for _ in 0..5 {
                    match route.finish(&mut s)? {
                        Output::Frame => break,
                        Output::Stop(0, 2000) => fade = true,
                        Output::Sound(..) => {}
                        _ => panic!("unexpected menu effect"),
                    }
                }
            }
            assert!(fade);
            advance(&mut s, 119, 0);
            assert!(s.neko.chapter.tick(&mut s.scene, &InputFrame::default(), 0));
            match route.finish(&mut s)? {
                Output::NekoChapter(_) if skip => {}
                Output::EnterScript if !skip => {
                    assert_eq!(s.neko.script.as_deref(), Some("scr/first.txt"))
                }
                _ => panic!("wrong menu return"),
            }
            assert_eq!(s.neko.chapter.reveal, 30);
        }
        Ok(())
    }
    #[test]
    #[ignore = "requires the local 2007 player"]
    fn mounted_application_bridge_and_title_asset_table() -> Result<()> {
        let exe = std::fs::read(std::env::var("NEKO_PLAYER_2007")?)?;
        let pe = PeData::parse(&exe)?;
        let intro = Intro::read(&pe)?;
        for (i, p) in intro.paths.iter().enumerate() {
            assert_eq!(p, &format!("obj/b_000_{i:03}.bmp"));
        }
        assert_eq!(intro.music, "bgm/m_004.ogg");
        assert_eq!(intro.confirm, "sys/001.ogg");
        Ok(())
    }
}
