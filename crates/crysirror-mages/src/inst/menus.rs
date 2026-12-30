// SPDX-License-Identifier: MPL-2.0
//! Menus, loading and what belongs to the game as a whole.

use super::no_such;
use crate::{
    engine::Engine,
    input::pad,
    ui::{Purpose, files},
    vars::*,
    vm::Flow,
};
use anyhow::{Context, Result};

/// `SW_TITLECUR1` before anything was chosen.
const NO_ENTRY: i32 = 0xFF;

impl Engine {
    pub(super) fn menu_instruction(&mut self, code: u8) -> Result<Flow> {
        match code {
            0x00 => return self.initialize(),
            // SaveSlot
            0x09 => {
                self.args::<2>()?;
            }
            // SystemMain, AllClear, AchChkTitle, ChkClearFlag: without operands.
            0x0A | 0x1E | 0x2D | 0x2F => {}
            // GameInfoInit, ClearFlagChk, Option, SystemDataReset, DebugData,
            // AchievementMenu, SoundMenu, Album, MovieMode, ClistInit: the menus follow
            // the shared words.
            0x0C | 0x12..=0x15 | 0x1C | 0x1D | 0x1F..=0x21 => {
                self.byte()?;
            }
            // Of this game alone.
            0x0F => {
                self.byte()?;
                self.args::<3>()?;
                return self.unknown(0x10, code);
            }
            0x10 => {
                self.byte()?;
                self.args::<2>()?;
                return self.unknown(0x10, code);
            }
            0x11 if self.vm.external_wave => {
                let bits = self.arg()?;
                let result = self.actor(false, bits, None)?;
                self.vars[5109 + 40 * bits.trailing_zeros() as usize] = 0xffff;
                return Ok(result);
            }
            0x11 => {
                self.byte()?;
                let kind = self.byte()?;
                if kind != 2 {
                    self.args::<3>()?;
                }
                if kind != 0 && kind != 2 {
                    self.args::<4>()?;
                }
                return self.unknown(0x10, code);
            }
            // Help: manuals need no loading.
            0x1B => {
                if self.byte()? == 0 {
                    self.vars.set_flag(SF_MANUALLOAD, false);
                    self.vars.set_flag(SF_MANUALLOAD_COMPLETE, true);
                    self.vars.set_flag(SF_MANUALLOAD_END, false);
                }
            }
            0x22 => return self.auto_save(),
            // SaveMenuOld
            0x23 => return self.save_menu(),
            // LoadDataOld
            0x24 => {
                let slot = usize::try_from(self.arg()?)?;
                let entry = files::entry(self, self.ui.files.purpose, slot).cloned();
                let entry = entry.with_context(|| format!("save {slot} is empty"))?;
                entry.restore(&mut self.vars, &mut self.vm)?;
                if self.vars[SW_MESWINDOW_COLOR] == 0 {
                    self.vars[SW_MESWINDOW_COLOR] = 0xFF_FFFF;
                }
            }
            // SetPlayMode
            0x28 => {
                let mode = self.arg()?;
                (self.auto_mode, self.skip_mode) = match mode {
                    4 => (false, true),
                    _ => (mode & 4 != 0, mode & 3 != 0),
                };
            }
            // SetEVflag
            0x29 => {
                if self.vm.external_text() {
                    // Later SC3 variants prefix the expression with a byte.
                    let kind = self.byte()?;
                    anyhow::ensure!(kind == 0, "unknown SetEVflag kind {kind}");
                }
                let picture = self.arg()?;
                self.save.unlock_picture(picture);
            }
            0x2a if self.vm.external_wave => {
                let slot = self.byte()? as usize;
                anyhow::ensure!(slot < 4, "invalid cut-in slot");
                let [mode, a, b] = self.args()?;
                self.vars[5800 + 20 * slot] = if mode == 0 {
                    0
                } else {
                    anyhow::ensure!(
                        a.count_ones() == 1 && b.count_ones() == 1,
                        "invalid cut-in mask"
                    );
                    (mode << 16) | ((a.trailing_zeros() as i32) << 8) | (b.trailing_zeros() as i32)
                };
            }
            // SetCutin
            0x2A => {
                self.byte()?;
                self.args::<3>()?;
                return self.left_out("cut-ins (10 2A)");
            }
            // SetSceneViewFlag
            0x2E => {
                self.arg()?;
            }
            0x34 if self.vm.sousou => return self.sousou_title(),
            0x34 if self.vm.external_wave => return self.wave_title(),
            // TitleMenuOld
            0x34 => return Ok(self.title_menu()),
            // For later games of the engine.
            0x37..=0x3A => return self.other_games(code),
            _ => return no_such(0x10, code),
        }
        Ok(Flow::Next)
    }

    /// Tells the script of a choice with the button that it waits for.
    fn confirm(&mut self) {
        self.input.pressed |= pad::A;
    }

    pub(super) fn system_menu(&mut self) -> Result<Flow> {
        if self.byte()? == 1 && std::mem::take(&mut self.ui.system.chosen) {
            self.confirm();
        }
        Ok(Flow::Next)
    }

    fn save_menu(&mut self) -> Result<Flow> {
        match self.byte()? {
            0 => {
                let purpose = self.byte()?;
                let purpose = Purpose::from_script(purpose)
                    .with_context(|| format!("save menu {purpose}"))?;
                self.ui.files.purpose = purpose;
                self.vars[SW_SAVEFILESTATUS] = 0;
                return Ok(Flow::retry_if(self.ui.files.fade.moving()));
            }
            1 => {
                if std::mem::take(&mut self.ui.files.chosen) {
                    self.confirm();
                }
            }
            2 => self.ui.files.stale = true,
            10 => {
                self.byte()?;
            }
            _ => {}
        }
        Ok(Flow::Next)
    }

    /// Waits until something was chosen or the player went back.
    fn title_menu(&mut self) -> Flow {
        if self.vars[SW_TITLECUR1] == NO_ENTRY {
            self.vars[SW_TITLECUR1] = 0;
        }
        if std::mem::take(&mut self.ui.title.chosen) {
            self.confirm();
            return Flow::Next;
        }
        Flow::retry_if(!self.input.any(pad::B))
    }

    // Multilingual PC: 0x44fa20 dispatches setup/update/close.
    // The script advances the title once per frame and polls flag 1241.
    fn wave_title(&mut self) -> Result<Flow> {
        const STAGE: usize = 2115;
        const TIMER: usize = 2117;
        const SELECTED: usize = 2139;
        match self.byte()? {
            0 => {
                self.vars[SELECTED] = 0;
                self.vars.set_flag(1241, false);
            }
            1 => {
                let stage = self.vars[STAGE];
                let confirm = self.input.any(pad::A | pad::START) || self.input.clicked();
                let mut next = stage;
                match stage {
                    1 => {
                        if confirm || self.input.pressed != 0 {
                            next = 2;
                            self.vars[2116] = 0;
                        }
                        self.vars[2116] = self.vars[2116].saturating_add(1);
                    }
                    2 | 4..=11 | 18 | 19 | 21..=23 | 25 => {
                        self.vars[TIMER] = self.vars[TIMER].saturating_add(1);
                        if self.vars[TIMER] >= if stage == 2 { 64 } else { 32 } {
                            next = match stage {
                                2 => 3,
                                4..=7 => stage + 10,
                                8..=11 | 19 => 13,
                                18 => 20,
                                _ => 24,
                            };
                            if next == 24 {
                                self.vars[SELECTED] = 0;
                            }
                            if matches!(next, 3 | 24) {
                                self.vars.set_flag(1241, true);
                            }
                        }
                    }
                    13 => {
                        if self.input.any(pad::B) {
                            self.vars[SELECTED] = 999;
                            self.vars.set_flag(1241, true);
                        } else if self.input.any(pad::A | pad::START)
                            || (self.input.clicked()
                                && crate::geometry::rect(495., 538., 290., 57.)
                                    .contains(self.input.pointer))
                        {
                            next = 22;
                        }
                    }
                    _ => {}
                }
                if next != stage {
                    self.vars[STAGE] = next;
                    self.vars[TIMER] = 0;
                }
            }
            2 => {
                self.vars.set_flag(1240, false);
            }
            k => anyhow::bail!("T-wave title operation {k}"),
        }
        Ok(Flow::Next)
    }

    pub(crate) fn draw_wave_title(&self, canvas: &mut crate::draw::Canvas) {
        use crate::{
            draw::{SCREEN, Texture, white},
            geometry::rect,
        };
        if !self.vars.flag(SF_TITLEMODE) {
            return;
        }
        let stage = self.vars[2115];
        let t = self.vars[2117].clamp(0, 32) as f32 / 32.;
        let opacity = match stage {
            0 => t,
            21..=23 | 25 => 1. - t,
            _ => 1.,
        };
        canvas.picture(
            Texture::System(30),
            rect(0., 0., 1920., 1080.),
            SCREEN,
            white(opacity),
        );
        let sheet = Texture::System(self.vm.local_file(2, 29) as u32);
        if matches!(stage, 1 | 2) {
            canvas.picture(
                sheet,
                rect(0., 360., 435., 74.),
                rect(495., 590., 290., 49.),
                white(if stage == 1 { 1. } else { 1. - t }),
            );
        } else if matches!(stage, 4..=23) {
            canvas.picture(
                sheet,
                rect(0., 0., 435., 86.),
                rect(495., 538., 290., 57.),
                white(opacity),
            );
        }
    }

    fn other_games(&mut self, code: u8) -> Result<Flow> {
        let kind = self.byte()?;
        match (code, kind) {
            (0x37, 0 | 1) => {
                self.byte()?;
                self.arg()?;
            }
            (0x37, 2 | 3) => {
                self.byte()?;
                self.arg()?;
                self.short()?;
            }
            (0x37, 4) => {
                for _ in 0..6 {
                    self.short()?;
                }
            }
            (0x37, 15) | (0x39, 4..=7 | 10 | 11) => {
                self.arg()?;
            }
            (0x37, 18) | (0x3A, 0) => {
                self.args::<2>()?;
            }
            (0x38, 0) => {
                self.short()?;
            }
            (0x39, 0) => {
                self.short()?;
                self.short()?;
            }
            (0x39, 2 | 3) => {
                self.arg()?;
                self.short()?;
            }
            _ => {}
        }
        self.unknown(0x10, code)
    }
}
