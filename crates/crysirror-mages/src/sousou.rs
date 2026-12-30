// SPDX-License-Identifier: MPL-2.0
//! Memories Off Sousou. _startup controls the title phases, fade, choice
//! branches and BGM. The host presents the system sheets selected by _system.
mod chat;
use crate::{
    draw::{Canvas, SCREEN, Texture, white},
    engine::Engine,
    geometry::{Rect, rect},
    input::pad,
    scene::background::Surface,
    vm::Flow,
};
use anyhow::Result;
pub(crate) use chat::Chat;

const MODE: usize = 0x844;
const COUNTER: usize = 0x848;
const ACTION: usize = 0x859;
const TITLE: usize = 0x800;
const CONFIRMED: usize = 0x801;
const SPLASH: usize = 0xc80;
const LOGO_ALPHA: usize = 0x1127;
const START: Rect = rect(946., 251., 276., 51.);
const START_BUTTON: Rect = rect(548., 484., 184., 34.);

#[derive(Default)]
pub(crate) struct Title {
    background: Option<u32>,
    chip: Option<u32>,
}
impl Title {
    pub fn load(&mut self, surface: i32, id: u32) {
        match surface {
            3 => self.chip = Some(id),
            4 => self.background = Some(id),
            _ => {}
        }
    }
    pub fn release(&mut self, surface: i32) {
        match surface {
            3 => self.chip = None,
            4 => self.background = None,
            _ => {}
        }
    }
}

impl Engine {
    pub(crate) fn sousou_title(&mut self) -> Result<Flow> {
        match self.byte()? {
            5 => self.sousou_title = Title::default(),
            0 | 2 => {
                self.vars.set_flag(CONFIRMED, false);
                self.vars[ACTION] = 0;
            }
            1 => {
                let confirm = self.input.any(pad::A | pad::START)
                    || (self.input.clicked() && START_BUTTON.contains(self.input.pointer));
                match self.vars[MODE] {
                    1 if self.input.pressed != 0 || self.input.clicked() => {
                        self.vars.set_flag(CONFIRMED, true)
                    }
                    5 if confirm => {
                        // Only the new game branch is mapped at present.
                        self.vars[ACTION] = 0;
                        self.vars.set_flag(CONFIRMED, true);
                    }
                    _ => {}
                }
            }
            4 => self.vars.set_flag(TITLE, false),
            kind => anyhow::bail!("unsupported Sousou title operation {kind}"),
        }
        Ok(Flow::Next)
    }
    pub(crate) fn draw_sousou_title(&self, canvas: &mut Canvas) {
        if self.vars.flag(SPLASH)
            && let Surface::File(file, size) = self.scene.backgrounds[0]
        {
            let opacity = 1. - self.vars[LOGO_ALPHA].clamp(0, 256) as f32 / 256.;
            canvas.picture(
                Texture::Background(file),
                rect(0., 0., size.x, size.y),
                SCREEN,
                white(opacity),
            );
        }
        if !self.vars.flag(TITLE) {
            return;
        }
        let stage = self.vars[MODE];
        let t = self.vars[COUNTER].clamp(0, 32) as f32 / 32.;
        if let Some(id) = self.sousou_title.background {
            canvas.picture(
                Texture::System(id),
                rect(0., 0., 1920., 1080.),
                SCREEN,
                white(match stage {
                    0 => t,
                    6 => 1. - t,
                    _ => 1.,
                }),
            );
        }
        if let Some(id) = self.sousou_title.chip {
            let sheet = Texture::System(id);
            let alpha = if stage == 6 {
                1. - t
            } else if stage == 0 {
                t
            } else {
                1.
            };
            canvas.picture(
                sheet.clone(),
                rect(2., 2., 940., 300.),
                rect(327., 64., 626., 200.),
                white(alpha),
            );
            if matches!(stage, 1 | 2) {
                canvas.picture(
                    sheet,
                    rect(946., 2., 550., 41.),
                    rect(457., 488., 366., 27.),
                    white(if stage == 1 { 1. } else { 1. - t }),
                );
            } else if matches!(stage, 4..=6) {
                canvas.picture(
                    sheet,
                    START,
                    START_BUTTON,
                    white(if stage == 4 { t } else { alpha }),
                );
            }
        }
    }
}

// 10 2C programs parallel work-word interpolations. The script's durations
// (e.g. 266 and 533 ms) span 16 and 32 simulation frames respectively.
#[derive(Default)]
pub(crate) struct Tween {
    frames: u32,
    elapsed: u32,
    active: bool,
    tracks: Vec<(usize, i32, i32)>,
}
impl Tween {
    pub fn step(&mut self, vars: &mut crate::vars::Vars) {
        if !self.active {
            return;
        }
        self.elapsed += 1;
        let t = f64::from(self.elapsed) / f64::from(self.frames);
        for &(word, start, end) in &self.tracks {
            vars[word] = (f64::from(start) * (1. - t) + f64::from(end) * t).round() as i32;
        }
        self.active = self.elapsed < self.frames;
    }
}
impl Engine {
    pub(crate) fn tween(&mut self) -> Result<Flow> {
        use anyhow::{Context, ensure};
        let kind = self.byte()?;
        // Chapter teardown after ThreadControl(group, destroy). Unlike
        // operations 0..3 it has no ID. Cancel pending writes to the next
        // scene; exact treatment of a track still in flight is unverified.
        if kind == 10 {
            self.tweens.clear();
            return Ok(Flow::Next);
        }
        let id = self.arg()?;
        ensure!((0..4096).contains(&id), "invalid tween ID {id}");
        match kind {
            0 => {
                let [curve, ms] = self.args()?;
                ensure!(
                    curve == 0 && ms >= 0,
                    "unsupported tween curve {curve} or duration {ms}"
                );
                let frames = (ms as u64 * 60).div_ceil(1000) as u32;
                self.tweens.insert(
                    id,
                    Tween {
                        frames,
                        ..Default::default()
                    },
                );
            }
            1 => {
                let [index, from, curve, to] = self.args()?;
                self.vars.word(index)?;
                ensure!(curve == 0, "unsupported tween track {curve}");
                let tween = self.tweens.get_mut(&id).context("missing tween")?;
                ensure!(tween.tracks.len() < 256, "too many tween tracks");
                tween.tracks.push((index as usize, from, to));
            }
            2 => {
                let tween = self.tweens.get_mut(&id).context("missing tween")?;
                tween.elapsed = 0;
                tween.active = tween.frames != 0;
                for &(word, from, to) in &tween.tracks {
                    self.vars[word] = if tween.active { from } else { to };
                }
            }
            3 => {
                let wait = self.byte()?;
                ensure!(wait <= 1, "unsupported tween wait {wait}");
                return Ok(Flow::retry_if(
                    self.tweens.get(&id).is_some_and(|t| t.active),
                ));
            }
            _ => anyhow::bail!("unsupported tween operation {kind}"),
        }
        Ok(Flow::Next)
    }
    pub(crate) fn set_checkpoint(&mut self) -> Result<()> {
        let id = self.short()?;
        let pc = self.here()?.return_pc(id)?;
        let tid = self.vm.current;
        self.vm.checkpoint = Some((tid, self.vm.thread()[crate::vm::field::BUFFER], pc as i32));
        Ok(())
    }
}

impl Engine {
    pub(crate) fn draw_sousou_text(&self, canvas: &mut Canvas) {
        use crate::{draw::black, geometry::vec2, vars::SF_UIHIDDEN};
        if self.vars.flag(SF_UIHIDDEN) {
            return;
        }
        for page in self.pages.iter().rev() {
            if page.fade.is_out() || page.text.is_empty() {
                continue;
            }
            let opacity = page.fade.smooth();
            let first = canvas.draws.len();
            if page
                .text
                .glyphs
                .first()
                .is_some_and(|glyph| glyph.rect.y > 700.)
            {
                canvas.fill(rect(80., 710., 1760., 340.), black(0.68 * opacity));
            }
            if page.name_shown {
                crate::text::draw(canvas, &page.text.name, vec2(0., 0.), opacity, true);
            }
            page.text.draw(canvas, vec2(0., 0.), opacity, true);
            // SC3 lays this edition out in 1920x1080 authoring units.
            for draw in &mut canvas.draws[first..] {
                let d = &mut draw.target;
                *d = rect(d.x / 1.5, d.y / 1.5, d.w / 1.5, d.h / 1.5);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{Files, Mount, Store};
    use crate::input::Buttons;
    use crate::vm::field;
    struct Fixture;
    impl Store for Fixture {
        fn load(&self, _: &str) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn save(&mut self, _: &str, _: &[u8]) -> Result<()> {
            anyhow::bail!("unexpected write")
        }
    }
    fn sc3(code: &[u8], returns: &[u32]) -> Vec<u8> {
        let mut data = b"SC3\0".to_vec();
        let table = 16 + code.len() as u32;
        for v in [table, table, 16] {
            data.extend(v.to_le_bytes())
        }
        data.extend(code);
        for pc in returns {
            data.extend(pc.to_le_bytes())
        }
        data
    }
    impl Files for Fixture {
        fn exists(&self, m: Mount, id: u32) -> bool {
            matches!(m, Mount::Script | Mount::Messages) && matches!(id, 4 | 5)
        }
        fn read(&self, m: Mount, id: u32) -> Result<Vec<u8>> {
            match (m, id) {
                (Mount::Messages, 1) => {
                    let mut bank = b"MES\0".to_vec();
                    for word in [1u32, 1, 24, 100, 0] {
                        bank.extend(word.to_le_bytes());
                    }
                    bank.extend([0x80, 0, 0, 1, 0xff]);
                    Ok(bank)
                }
                (Mount::Messages, 4 | 5) => Ok(b"MES\0\x01\0\0\0\0\0\0\0\x10\0\0\0".to_vec()),
                (Mount::Script, 4) => Ok(sc3(
                    &[
                        0, 4, 0, 0x81, 0, 0, 0x85, 0, 0, // script and messages
                        0, 13, 0x81, 0, 0, 0, 0, 0, 0, // call with return ID 0
                        0,
                        0, // would destroy the main thread if the return table were ignored
                        0, 1, 128, 0x81, 0, 0, 0x81, 0, 0, 1, 0, b'U', b'I', 0, 0, 6,
                    ],
                    &[36],
                )),
                (Mount::Script, 5) => {
                    let mut script = b"SC3\0".to_vec();
                    for word in [30u32, 30, 20, 28] {
                        script.extend(word.to_le_bytes());
                    }
                    script.extend([0, 18, 0, 0x83, 0, 0, 0, 14, 0, 6]);
                    Ok(script)
                }
                _ => anyhow::bail!("missing"),
            }
        }
    }
    #[test]
    fn call_returns_via_table_and_named_child_gets_its_own_stack() -> Result<()> {
        let mut e = Engine::new(Box::new(Fixture), Box::new(Fixture), 42)?;
        e.update(Buttons::default())?;
        assert!(e.vars.flag(3));
        assert_eq!(e.vm.thread_names[1].as_deref(), Some("UI"));
        assert_eq!(e.vm.threads[0].as_ref().unwrap()[field::DEPTH], 0);
        Ok(())
    }
    fn program(code: &[u8]) -> Result<Engine> {
        let mut e = Engine::new(Box::new(Fixture), Box::new(Fixture), 42)?;
        e.vm.buffers[0] = Some(crate::script::Script::new(4, sc3(code, &[]))?);
        Ok(e)
    }
    #[test]
    fn wave_move_operands_block_retry_and_pose_table() -> Result<()> {
        let mut code = vec![0x10, 13, 0, 0x10, 13, 5];
        for n in [1, 1, 12, 6, 3, 0, 0] {
            code.extend([0x80 | n, 0, 0]);
        }
        code.extend([
            0x10, 13, 3, 0x10, 13, 4, 0x81, 0, 0, 0x85, 0, 0, 0x10, 13, 2, 0x81, 0, 0, 0x10, 0x16,
            0x8b, 0, 0, 0x86, 0, 0, 0, 6,
        ]);
        let mut e = program(&code)?;
        e.vm.sousou = false;
        e.run_thread(0)?;
        assert_eq!(e.vars[5], 2);
        assert_eq!(e.vars[crate::vars::SW_CHA1POSX], 8);
        e.run_thread(0)?;
        assert_eq!(e.vars[crate::vars::SW_CHA1POSX], 12);
        assert_eq!(e.vars[6], 5);
        Ok(())
    }
    #[test]
    fn wave_multilingual_maps_files_and_keeps_two_byte_mes_glyphs() -> Result<()> {
        let mut e = program(&[0, 0x5a, 1, 0, 0, 6])?;
        e.vm.sousou = false;
        e.vm.external_wave = true;
        e.vm.language = 2;
        let mut data = b"SC3\0".to_vec();
        for word in [38u32, 38, 20, 26] {
            data.extend(word.to_le_bytes());
        }
        data.extend([0, 0x5a, 1, 0, 0, 6]);
        for word in [3u16, 2, 29, 35, 36, 65535] {
            data.extend(word.to_le_bytes());
        }
        e.vm.buffers[0] = Some(crate::script::Script::new(0, data)?);
        e.vm.thread()[field::ADDRESS] = 20;
        e.run_thread(0)?;
        assert_eq!(e.vm.local_file(2, 29), 36);
        assert_eq!(e.vm.local_file(1, 29), 29);
        e.load_messages(0, 1)?;
        let text = e.tokens(e.vm.message(0, 100)?)?;
        assert_eq!(text[0], crate::text::Token::Glyph(0));
        Ok(())
    }

    #[test]
    fn wave_mes_label_terminator_is_a_pair_at_a_glyph_boundary() -> Result<()> {
        let mut script = crate::script::Script {
            id: 10,
            data: b"MES\0\x80\x05\x81\x01\x05\xff".to_vec(),
        };
        use crate::text::{Token::Glyph, read_tokens};
        assert_eq!(read_tokens(&script, 4, false)?, [Glyph(5), Glyph(257)]);
        script.data.pop();
        assert!(read_tokens(&script, 4, false).is_err());
        Ok(())
    }

    #[test]
    fn wave_save_flags_and_checkpoint_follow_the_scenario_thread() -> Result<()> {
        let mut e = program(&[0, 42, 40, 0, 42, 45, 0, 42, 46, 0, 42, 47, 0, 6])?;
        e.vm.sousou = false;
        e.vm.external_wave = true;
        e.vars[3333] = 9;
        e.run_thread(0)?;
        assert_eq!(e.vars[3333], 0);
        for flag in 1370..=1372 {
            assert!(e.vars.flag(flag));
        }
        let tid = e.vm.create(5, 0, 16)?;
        e.vm.checkpoint = Some((tid, 0, 19));
        let entry = crate::save::Entry::capture(&e.vars, &e.vm).unwrap();
        entry.restore(&mut e.vars, &mut e.vm)?;
        assert_eq!(e.vm.threads[tid].as_ref().unwrap()[field::ADDRESS], 19);
        Ok(())
    }
    #[test]
    fn system_snapshot_flags_and_noop_end_steps() -> Result<()> {
        let mut e = program(&[0, 42, 40, 0, 42, 41, 0, 42, 45, 0, 42, 46, 0, 42, 47, 0, 6])?;
        e.vars[640] = 21;
        e.vars[crate::vars::SW_SAVEERRORCODE] = 77;
        e.run_thread(0)?;
        assert_eq!(e.vars[crate::vars::SW_SAVEERRORCODE], 77);
        assert!(e.vars.flag(0x832) && e.vars.flag(0x833));
        e.vars[640] = 0;
        e.load_system_save()?;
        assert_eq!(e.vars[640], 21);
        Ok(())
    }
    #[test]
    fn extended_motor_operands_and_time_limit() -> Result<()> {
        let mut e = program(&[
            0, 0x4e, 1, 0x80, 0, 0, 0x87, 0, 0, 0x82, 0, 0, 0x81, 0, 0, 0, 6, 0, 6, 0, 6,
        ])?;
        e.update(Buttons::default())?;
        assert_eq!(e.rumble, [7, 2]);
        e.update(Buttons::default())?;
        assert_eq!(e.rumble, [0, 0]);
        Ok(())
    }
    #[test]
    fn choco_scroll_wait_and_stamp_on_other_channel() -> Result<()> {
        let mut code = vec![1, 30, 0, 0x81, 0, 0];
        for _ in 0..5 {
            code.extend([1, 30, 1, 0x80, 0, 0, 0x82, 0, 0, 0x80, 0, 0, 0x81, 0, 0, 0]);
        }
        code.extend([
            1, 30, 2, 1, 30, 5, 0x81, 0, 0, 1, 30, 20, 0x81, 0, 0, 0x80, 0, 0, 0x81, 0, 0, 0x82, 0,
            0, 0, 0, 6,
        ]);
        let address = 16 + code.len();
        code.extend(0u32.to_le_bytes());
        code.extend(100u32.to_le_bytes());
        let mut e = program(&code)?;
        e.load_messages(0, 1)?;
        for table in [7, 8] {
            e.vm.text_tables[table] = crate::vm::Location { buffer: 0, address };
        }
        assert_eq!(e.instruction()?, Flow::Next);
        e.vars[0x1700] = 256;
        e.run_thread(0)?;
        assert_eq!(e.vars[0x16fe], 844);
        assert_eq!(e.vars[0x1702], 0);
        for _ in 0..32 {
            e.chat.step(&mut e.vars);
        }
        e.run_thread(0)?;
        assert_eq!(e.vars[0x16fd], 124);
        assert_eq!(e.vars[0x1702], 228);
        e.vars[0x1704] = 256;
        let mut canvas = Canvas::default();
        e.chat.draw(&e.vars, &mut canvas);
        assert!(canvas.draws.len() >= 5);
        Ok(())
    }
    #[test]
    fn simultaneous_tracks_reach_end_and_stop_writing() {
        let mut vars = crate::vars::Vars::default();
        let mut t = Tween {
            active: true,
            frames: 2,
            elapsed: 0,
            tracks: vec![(1, 256, 0), (2, -20, 10)],
        };
        t.step(&mut vars);
        assert_eq!([vars[1], vars[2]], [128, -5]);
        t.step(&mut vars);
        assert_eq!([vars[1], vars[2]], [0, 10]);
        vars[1] = 11;
        t.step(&mut vars);
        assert_eq!(vars[1], 11);
    }
}
