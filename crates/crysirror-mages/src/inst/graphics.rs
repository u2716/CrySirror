// SPDX-License-Identifier: MPL-2.0
//! Backgrounds, characters, surfaces and movies.

use super::no_such;
use crate::{
    draw::rgb,
    engine::Engine,
    files::Mount,
    geometry::vec2,
    input::Control,
    picture,
    scene::{
        BACKGROUNDS, CHARACTERS, STRIDE,
        background::{Surface, Wave},
        character::{Character, Layout},
        slot,
    },
    vars::*,
    vm::{Flow, field},
};
use anyhow::{Context, Result, ensure};

const NONE: i32 = 0xFFFF;
/// Words that describe one movie player.
const MOVIE_STRIDE: usize = 20;
/// The movie is played again as it was when the game was saved.
const RESUME: u8 = 99;
/// Modes from this one on belong to the second player.
const SECOND_PLAYER: u8 = 20;
/// Frames until a cancelled movie ends.
const CANCEL_FRAMES: i32 = 8;
/// Added to the number of a movie that is loaded ahead.
const LOADED: i32 = 1000;

/// Whether a movie starts again at its end. The older instructions repeat only one mode.
fn repeats(mode: u8, newer: bool) -> bool {
    match mode % SECOND_PLAYER {
        2 | 3 | 5 | 10 | 11 | 13 if newer => true,
        mode => mode == 5,
    }
}

fn background_slot(bits: i32) -> Result<usize> {
    let slot = slot(bits);
    ensure!(slot < BACKGROUNDS, "background buffer {bits:#x}");
    Ok(slot)
}

fn character_slot(bits: i32) -> Result<usize> {
    let slot = slot(bits);
    ensure!(slot < CHARACTERS, "character buffer {bits:#x}");
    Ok(slot)
}

impl Engine {
    pub(super) fn surface_instruction(&mut self, code: u8) -> Result<Flow> {
        match code {
            0x1e if self.vm.sousou => return self.chat_instruction(),
            // LoadFontMeta. Both PNG sheets precede their metrics in the system MPK.
            0x30 if self.vm.sousou => {
                let kind = self.byte()?;
                let [font, archive, file] = self.args()?;
                ensure!(
                    kind == 0 && archive == 2 && (0..=1).contains(&font) && file == 28 + font * 2,
                    "unsupported SC3 font metadata {kind}/{font}/{archive}/{file}"
                );
                let bytes = self.files.read(Mount::System, file as u32)?;
                self.fonts[font as usize] = Some(std::sync::Arc::new(crate::text::Atlas::parse(
                    file as u32 - 1,
                    &bytes,
                )?));
            }
            // CreateSurf: all surfaces are there already.
            0x00 => {
                self.byte()?;
                self.args::<3>()?;
            }
            // ReleaseSurf
            0x01 | 0x03 => {
                if self.vm.sousou && code == 1 {
                    let kind = self.byte()?;
                    ensure!(kind == 1, "unsupported SC3 release type {kind}");
                    let id = self.arg()?;
                    self.sousou_title.release(id);
                    return Ok(Flow::Next);
                }
                let id = self.arg()?;
                if let Some(surface) = self.surface(id) {
                    *surface = Surface::Empty;
                }
            }
            // LoadPic: into a background, or a picture of a menu, which the menus load.
            0x02 => {
                let [surface, archive, file] = self.args()?;
                let file = self.vm.local_file(archive, file);
                if archive == 2 && self.vm.sousou {
                    self.sousou_title.load(surface, file.try_into()?);
                }
                if archive == 0 {
                    let slot = usize::try_from(surface)
                        .ok()
                        .filter(|slot| *slot < BACKGROUNDS)
                        .with_context(|| format!("surface {surface}"))?;
                    let word = SW_BG1NO + STRIDE * slot;
                    if self.vars[word] != file {
                        self.vars[word] = file;
                        self.load_background(slot, file);
                        return Ok(Flow::Block);
                    }
                }
            }
            // SurfFill
            0x04 => {
                let [id, r, g, b, _] = self.args()?;
                let color = [r, g, b].map(|part| part.clamp(0, 255) as f32 / 255.0);
                if let Some(surface) = self.surface(id) {
                    *surface = Surface::Color(color);
                }
            }
            // SCcapture
            0x20 => {
                let id = self.arg()?;
                let picture = self.last_picture();
                if let (Some(surface), Some(picture)) = (self.surface(id), picture) {
                    *surface = Surface::Screen(picture);
                }
            }
            _ => return no_such(1, code),
        }
        Ok(Flow::Next)
    }

    fn surface(&mut self, id: i32) -> Option<&mut Surface> {
        let id = usize::try_from(id).ok()?;
        self.scene.backgrounds.get_mut(id)
    }

    fn load_background(&mut self, slot: usize, id: i32) {
        let load = |engine: &mut Self| -> Result<Surface> {
            let id = u32::try_from(id)?;
            let data = engine.files.read(Mount::Background, id)?;
            let [width, height] = picture::size(&data)?;
            Ok(Surface::File(id, vec2(width as f32, height as f32)))
        };
        self.scene.backgrounds[slot] = load(self).unwrap_or_else(|error| {
            self.note(format!("background {id}: {error:#}"));
            Surface::Empty
        });
    }

    fn load_character(&mut self, slot: usize, id: i32) {
        let load = |engine: &mut Self| -> Result<Character> {
            let file = u32::try_from(id)?;
            let layout = engine.files.read(Mount::Character, file + 1)?;
            Ok(Character {
                file,
                layout: Layout::read(&layout)?,
            })
        };
        self.scene.characters[slot] = load(self)
            .inspect_err(|error| self.note(format!("character {id}: {error:#}")))
            .ok();
    }

    /// The buffer a background's or character's words name as its picture.
    fn picture_slot(&self, word: usize, slot: usize, count: usize) -> Result<usize> {
        let buffer = self.vars[word + slot];
        usize::try_from(buffer)
            .ok()
            .filter(|buffer| *buffer < count)
            .with_context(|| format!("picture buffer {buffer}"))
    }

    fn swap(&mut self, words: usize, surfaces: usize, flags: usize, from: usize, to: usize) {
        let stride = if self.vm.external_wave { 40 } else { STRIDE };
        for word in 0..stride {
            let at = |slot: usize| words + stride * slot + word;
            self.vars.work.swap(at(from), at(to));
        }
        self.vars.work.swap(surfaces + from, surfaces + to);
        let [first, second] = [from, to].map(|slot| self.vars.flag(flags + slot));
        self.vars.set_flag(flags + from, second);
        self.vars.set_flag(flags + to, first);
    }

    pub(super) fn scene_instruction(&mut self, code: u8) -> Result<Flow> {
        match code {
            0x10 if self.vm.external_wave => {
                let slot = background_slot(self.arg()?)?;
                self.vars[4507 + slot * 40] = NONE;
                let surface = self.picture_slot(3400, slot, BACKGROUNDS)?;
                self.scene.backgrounds[surface] = Surface::Empty;
            }
            // BGload
            0x01 => {
                let kind = if self.vm.sousou { self.byte()? } else { 0 };
                let [bits, file] = self.args()?;
                if kind & 0x7f == 0x10 {
                    self.arg()?;
                    self.note("BGload extra parameter");
                }
                if kind & 0x80 != 0 {
                    let mut n = 0;
                    while self.byte()? != 0 {
                        n += 1;
                        ensure!(n <= 1024, "SC3 background name length");
                    }
                }
                return self.show_background(background_slot(bits)?, self.vm.local_file(0, file));
            }
            // BGswap
            0x02 => {
                let [from, to] = self.args()?;
                let [from, to] = [background_slot(from)?, background_slot(to)?];
                if self.vm.external_wave {
                    self.swap(4500, 3400, SF_BG1DISP, from, to);
                } else {
                    self.swap(SW_BG1POSX, SW_BG1SURF, SF_BG1DISP, from, to);
                }
            }
            // BGsetColor
            0x03 => {
                let [bits, color] = self.args()?;
                let slot = background_slot(bits)?;
                let surface = self.picture_slot(
                    if self.vm.external_wave {
                        3400
                    } else {
                        SW_BG1SURF
                    },
                    slot,
                    BACKGROUNDS,
                )?;
                self.scene.backgrounds[surface] = Surface::Color(rgb(color as u32));
                self.vars[if self.vm.external_wave {
                    4507 + 40 * slot
                } else {
                    SW_BG1NO + STRIDE * slot
                }] = NONE;
            }
            // BGsetLink
            0x04 => {
                let second = self.byte()? != 0;
                let [parent, child, direction] = self.args()?;
                let word = if second { SW_BGLINK2 } else { SW_BGLINK };
                self.vars[word] = (direction << 16)
                    .wrapping_add(parent << 8)
                    .wrapping_add(child);
            }
            // Sousou releases a background by buffer bit, e.g. the language overlay.
            0x05 if self.vm.sousou => {
                let slot = background_slot(self.arg()?)?;
                let surface = self.picture_slot(SW_BG1SURF, slot, BACKGROUNDS)?;
                self.scene.backgrounds[surface] = Surface::Empty;
                self.vars[SW_BG1NO + STRIDE * slot] = NONE;
            }
            // The paired load/release commands address the same character
            // buffers. Sousou packs pose and file in one expression.
            0x0f | 0x3c if self.vm.sousou => {
                let kind = self.byte()?;
                ensure!(kind <= 1, "unsupported actor load {kind}");
                let [bits, file] = self.args()?;
                return self.actor(code == 0x3c, bits, Some(file));
            }
            0x10 | 0x3d if self.vm.sousou => {
                let bits = self.arg()?;
                return self.actor(code == 0x3d, bits, None);
            }
            // CHAload
            0x05 => {
                self.byte()?;
                let [bits, file] = self.args()?;
                if self.vm.external_wave {
                    return self.actor(false, bits, Some(file));
                }
                return self.show_character(character_slot(bits)?, file);
            }
            // CHAswap
            0x06 => {
                let [from, to] = self.args()?;
                let [from, to] = [character_slot(from)?, character_slot(to)?];
                if self.vm.external_wave {
                    self.swap(5100, 3450, 2410, from, to);
                    if from != to {
                        let a = self.actors.remove(&(false, from));
                        let b = self.actors.remove(&(false, to));
                        if let Some(actor) = a {
                            self.actors.insert((false, to), actor);
                        }
                        if let Some(actor) = b {
                            self.actors.insert((false, from), actor);
                        }
                    }
                } else {
                    self.swap(SW_CHA1POSX, SW_CHA1SURF, SF_CHA1DISP, from, to);
                }
            }
            // BGcopy
            0x07 => {
                let [from, to] = self.args()?;
                let from = background_slot(from)?;
                let file = self.vars[if self.vm.external_wave {
                    4507 + 40 * from
                } else {
                    SW_BG1NO + STRIDE * from
                }];
                return self.show_background(background_slot(to)?, file);
            }
            // CHAcopy
            0x08 => {
                let [from, to] = self.args()?;
                if self.vm.external_wave {
                    let base = 5100 + 40 * character_slot(from)?;
                    let file = self.vars[base + 9] | (self.vars[base + 12] << 16);
                    return self.actor(false, to, Some(file));
                }
                let base = STRIDE * character_slot(from)?;
                let file = self.vars[SW_CHA1FACE + base] << 16 | self.vars[SW_CHA1NO + base];
                return self.show_character(character_slot(to)?, file);
            }
            // CharaLayerLoad: not known to take operands.
            0x0B => {}
            // CHAmove, script-driven. Retrying the blocking instruction
            // re-evaluates its mask and advances the sequence one step.
            0x0D => match self.byte()? {
                0 => self.scene.motion = Default::default(),
                1 => {
                    let mask = self.arg()?;
                    let at = self.label()?;
                    let buffer = self.vm.thread()[field::BUFFER];
                    self.scene.motion.bind(mask, self.vm.script(buffer)?, at)?;
                }
                2 => {
                    let mask = self.arg()?;
                    self.scene
                        .motion
                        .exec(&mut self.vars, self.vm.external_wave);
                    if self.scene.motion.remaining(mask) != 0 {
                        return Ok(Flow::Retry);
                    }
                }
                3 => self
                    .scene
                    .motion
                    .exec(&mut self.vars, self.vm.external_wave),
                4 => {
                    let [mask, target] = self.args()?;
                    *self.vars.word(target)? = self.scene.motion.remaining(mask);
                }
                5 => {
                    let args = self.args()?;
                    self.scene.motion.direct(args)?;
                }
                n => anyhow::bail!("unknown CHAmove mode {n}"),
            },
            // BGloadEx
            0x0E => {
                self.args::<2>()?;
                return self.unknown(0x10, code);
            }
            // T-wave PC 0x44e1e0 indexes 1,720 paired pose entries.
            0x16 => {
                let [pose, target] = self.args()?;
                ensure!((0..1720).contains(&pose), "GetCharaPause index {pose}");
                *self.vars.word(target)? = pose / 2;
            }
            // BGfadeExpInit
            0x17 => {
                let slot = background_slot(self.arg()?)?;
                let vm = &mut self.vm;
                self.scene.shatter(&self.vars, slot, |limit| {
                    limit.wrapping_mul(vm.random()) >> 15
                });
            }
            // BGeffectWave
            0x30 => return self.waves(),
            // BGeffect
            0x36 => {
                match self.byte()? {
                    0 | 5 => {
                        self.args::<4>()?;
                    }
                    1 | 3 | 9 => {
                        self.args::<2>()?;
                    }
                    6 | 7 => {
                        self.arg()?;
                    }
                    _ => {}
                }
                return self.left_out("an effect on backgrounds (10 36)");
            }
            _ => return no_such(0x10, code),
        }
        Ok(Flow::Next)
    }

    fn show_background(&mut self, slot: usize, file: i32) -> Result<Flow> {
        if self.vm.external_wave {
            let surface = self.picture_slot(3400, slot, BACKGROUNDS)?;
            self.vars[4507 + 40 * slot] = file;
            if (file as u32 >> 24) == 255 {
                self.scene.backgrounds[surface] = Surface::Color(rgb(file as u32));
            } else {
                self.load_background(surface, file);
            }
            return Ok(Flow::Block);
        }
        if self.vm.sousou && (file as u32 >> 24) == 255 {
            let buffer = self.picture_slot(SW_BG1SURF, slot, BACKGROUNDS)?;
            self.scene.backgrounds[buffer] = Surface::Color(rgb(file as u32));
            self.vars[SW_BG1NO + STRIDE * slot] = file;
            return Ok(Flow::Next);
        }
        let word = SW_BG1NO + STRIDE * slot;
        if self.vars[word] == file {
            return Ok(Flow::Next);
        }
        self.vars[word] = file;
        let surface = self.picture_slot(SW_BG1SURF, slot, BACKGROUNDS)?;
        self.load_background(surface, file);
        Ok(Flow::Block)
    }

    fn show_character(&mut self, slot: usize, file: i32) -> Result<Flow> {
        let base = STRIDE * slot;
        let (face, file) = (file >> 16, file & 0xFFFF);
        if face != 0 {
            self.vars[SW_CHA1FACE + base] = face;
        }
        if self.vars[SW_CHA1NO + base] == file {
            return Ok(Flow::Next);
        }
        self.vars[SW_CHA1NO + base] = file;
        let surface = self.picture_slot(SW_CHA1SURF, slot, CHARACTERS)?;
        self.load_character(surface, file);
        Ok(Flow::Block)
    }

    fn waves(&mut self) -> Result<Flow> {
        let kind = self.byte()?;
        let index = match kind {
            4 | 5 | 12 => self.arg()?,
            _ => 0,
        };
        let wave = match kind {
            1 | 3 | 4 | 5 | 11 | 12 => {
                let [edges, amplitude, phase, speed, frequency] = self.args()?;
                Wave {
                    edges,
                    amplitude,
                    phase,
                    speed,
                    frequency,
                }
            }
            _ => Wave::default(),
        };
        match kind {
            0 => self.scene.waves.clear(),
            1 => self.scene.waves.add(wave),
            4 => self.scene.waves.set(index as usize, wave),
            10 => self.scene.screen_waves.clear(),
            11 => self.scene.screen_waves.add(wave),
            12 => self.scene.screen_waves.set(index as usize, wave),
            2 => self.scene.character_waves.clear(),
            3 | 5 => {
                if kind == 3 {
                    self.scene.character_waves.add(wave);
                } else {
                    self.scene.character_waves.set(index as usize, wave);
                }
                return self.left_out("drawing waves on characters (10 30)");
            }
            _ => return self.unknown(0x10, 0x30),
        }
        Ok(Flow::Next)
    }

    pub(super) fn movie_instruction(&mut self, code: u8) -> Result<Flow> {
        match code {
            // PlayMovie
            0x22 | 0x27 | 0x2C => {
                let mut mode = self.byte()?;
                let view = if mode == RESUME {
                    let [old, view] = self.args()?;
                    mode = old as u8;
                    view
                } else {
                    self.byte()?.into()
                };
                let [movie, cancel] = self.args()?;
                self.play_movie(mode, view, movie, cancel != 0, repeats(mode, code != 0x22));
                return Ok(Flow::Block);
            }
            // MovieMain
            0x23 | 0x28 => return self.movie_state(),
            // LoadMovie
            0x24 | 0x29 => {
                let movie = self.arg()?;
                self.vars[SW_MOVIE_LOADNO] = movie.wrapping_add(LOADED);
            }
            // PlayMovieMemory: what LoadMovie named
            0x26 | 0x2A => {
                let mut mode = self.byte()?;
                let view = if mode == RESUME {
                    let [old, view] = self.args()?;
                    mode = old as u8;
                    view
                } else {
                    self.byte()?.into()
                };
                let cancel = self.arg()? != 0;
                let loaded = self.vars[SW_MOVIE_LOADNO].wrapping_sub(LOADED);
                if (0..NONE - LOADED).contains(&loaded) {
                    self.play_movie(mode, view, loaded, cancel, repeats(mode, code != 0x26));
                    return Ok(Flow::Block);
                }
            }
            // SFDpause
            0x2B => {
                let paused = self.byte()? != 0;
                self.movies.pause(paused);
            }
            _ => return no_such(1, code),
        }
        Ok(Flow::Next)
    }

    fn play_movie(&mut self, mode: u8, view: i32, movie: i32, cancel: bool, looping: bool) {
        if !self.has(Mount::Movie, movie) {
            return;
        }
        let player = usize::from(mode >= SECOND_PLAYER);
        self.vars.set_flag(SF_MOVIEFL + player, cancel);
        let base = MOVIE_STRIDE * player;
        self.vars[SW_MOVIE_PLAYNO + base] = movie;
        self.vars[SW_MOVIE_PLAYMODE + base] = i32::from(mode) + base as i32;
        self.vars[SW_MOVIE_PLAYVIEW + base] = view;
        self.vars[SW_MOVIE_LOADNO + base] = NONE;
        self.movies.play(player, movie as u32, looping, cancel);
        self.vars.set_flag(SF_MOVIE_DRAWWAIT + player, true);
        self.vars.set_flag(SF_MOVIEPLAY + player, true);
        self.vars.set_flag(SF_MOVIECANCEL + player, false);
    }

    /// The end of a movie as the host sees it.
    pub fn movie_ended(&mut self, player: usize) {
        self.vars.set_flag(SF_MOVIEPLAY + player, false);
    }

    fn stop_movie(&mut self, player: usize) {
        self.movies.stop(player);
        self.vars.set_flag(SF_MOVIELOADPLAYFL + player, false);
        self.vars.set_flag(SF_MOVIE_DRAWWAIT + player, false);
        let base = MOVIE_STRIDE * player;
        self.vars[SW_MOVIE_PLAYNO + base] = NONE;
        self.vars[SW_MOVIE_LOADNO + base] = NONE;
    }

    fn movie_state(&mut self) -> Result<Flow> {
        let kind = self.byte()?;
        let number = usize::from(kind >= SECOND_PLAYER);
        let playing = SF_MOVIEPLAY + number;
        let player = self.movies.players[number];
        let cancels = player.cancellable && self.input.control(Control::CancelMovie);
        match kind % SECOND_PLAYER {
            // Waits for the end.
            0 => {
                if self.vars.flag(playing) && player.cancelling != 0 {
                    self.movies.players[number].cancelling += 1;
                    if player.cancelling + 1 >= CANCEL_FRAMES {
                        self.vars.set_flag(playing, false);
                        self.vars.set_flag(SF_MOVIECANCEL + number, true);
                        self.movies.players[number].cancelling = 0;
                    }
                    return Ok(Flow::Retry);
                }
                if cancels {
                    let player = &mut self.movies.players[number];
                    (player.cancelling, player.cancellable) = (1, false);
                    return Ok(Flow::Retry);
                }
                if self.vars.flag(playing) {
                    return Ok(Flow::Retry);
                }
                self.stop_movie(number);
            }
            1 => {
                let state = self.vars.flag(playing);
                self.vm.thread()[field::PARAMETER] = state.into();
            }
            2 => {
                self.vars.set_flag(playing, false);
                self.stop_movie(number);
            }
            // Looks once whether it ended.
            3 => {
                if cancels {
                    self.vars.set_flag(playing, false);
                    self.vars.set_flag(SF_MOVIECANCEL + number, true);
                }
                if !self.vars.flag(playing) {
                    self.stop_movie(number);
                }
                if cancels {
                    return Ok(Flow::Block);
                }
            }
            // Waits for the start, which does not take long here.
            4 => {}
            _ => return self.left_out(&format!("movie step {kind} (01 23)")),
        }
        Ok(Flow::Next)
    }
}
