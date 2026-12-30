// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::service::{
    AudioAsset, AudioParameters, AudioRequest, PcmBus, TextInputSessionSpec,
};
use stage::planes::{Effect, Target};

impl Player {
    pub(super) fn name(&self, n: i32, direct: bool) -> Result<String> {
        let i = self.vars.arg(n, !direct);
        self.tables
            .as_ref()
            .context("missing file table")?
            .names
            .get(i as usize)
            .cloned()
            .with_context(|| format!("name index {i}"))
    }
    pub(super) fn sound(
        &mut self,
        h: &mut dyn HostServices,
        channel: u32,
        name: String,
        looping: bool,
    ) -> Result<()> {
        let (volume, bus) = match name.rsplit('.').next() {
            Some("ogg") => ("bgm", PcmBus::Music),
            Some("mid") => ("mid", PcmBus::Music),
            Some("wav") => ("wav", PcmBus::Sfx),
            Some("voi") => ("voi", PcmBus::Voice),
            _ => bail!("unknown sound {name}"),
        };
        self.play_asset(h, channel, volume, &name, bus, looping)
    }
    pub(super) fn play_asset(
        &mut self,
        h: &mut dyn HostServices,
        channel: u32,
        volume: &str,
        name: &str,
        bus: PcmBus,
        looping: bool,
    ) -> Result<()> {
        let path = VfsPath::new(Mount::Asset, &format!("__kaguya/{volume}/{name}"))?;
        self.audio.begin(
            h,
            AudioRequest::PlayAsset {
                channel,
                source: AudioAsset {
                    path,
                    frame_limit: None,
                },
                intro: None,
                parameters: AudioParameters {
                    looping,
                    bus,
                    ..Default::default()
                },
            },
        )?;
        Ok(())
    }
    fn system(&mut self, b: &[u8]) -> Result<()> {
        let slot = b[4] as usize;
        let flags = b[5];
        let value = self.system.get_mut(slot).context("system option")?;
        let arg = long(b, 8)?;
        let operation = if flags & 1 != 0 {
            1
        } else if flags & 2 != 0 {
            2
        } else if flags & 4 != 0 {
            flags & 20
        } else {
            flags & 24
        };
        match (slot, operation) {
            (1..=6 | 9 | 10 | 12 | 13, 1 | 2) => *value = (flags == 1) as i32,
            (8 | 11, 8 | 24) => *value = self.vars.arg(arg, flags & 16 != 0),
            (0..=6 | 8..=13, 20) => self.vars.set(arg, *value),
            _ => bail!("unknown system command {slot}/{flags}"),
        }
        Ok(())
    }
    fn print(&mut self, b: &[u8]) -> Result<()> {
        match b[4] {
            0 => {
                self.position = [
                    self.vars.arg(word(b, 8)? as i32, b[5] & 1 != 0),
                    self.vars.arg(word(b, 10)? as i32, b[5] & 2 != 0),
                ];
                self.highlight = self.vars.arg(word(b, 12)? as i32, b[5] & 4 != 0) != 0;
                self.printed = 0;
            }
            1 | 2 => {
                if b[4] == 1 {
                    if self.printed >= self.message.chars().count() {
                        return self.jump(long(b, 8)?);
                    }
                    self.printed += 1;
                } else {
                    self.printed = self.message.chars().count()
                }
                let text: String = self.message.chars().take(self.printed).collect();
                self.stage
                    .text(self.position[0], self.position[1], &text, self.highlight)?;
            }
            x => bail!("unknown print operation {x}"),
        }
        Ok(())
    }
    // Dispatch order follows Adv05 40D8A0. TRUE ends this interpreter tick.
    pub(super) fn adv(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        op: u16,
        b: &[u8],
    ) -> Result<bool> {
        let w = |i| word(b, i).map(i32::from);
        let s = |i| word(b, i).map(|x| x as i16 as i32);
        let f = b.get(4).copied().unwrap_or(0);
        let flags = b.get(5).copied().unwrap_or(0);
        let branch = |v: bool| v != (f & 1 != 0);
        let region = |at: usize, flags: u8, bit: u8| -> Result<Option<[i32; 4]>> {
            if flags & bit == 0 {
                return Ok(None);
            }
            let mut r = [0; 4];
            for (i, value) in r.iter_mut().enumerate() {
                let offset = at + 2 * i;
                *value = self.vars.arg(
                    if i < 2 && op != 30 {
                        s(offset)?
                    } else {
                        w(offset)?
                    },
                    flags & (bit << (i + 1)) != 0,
                );
            }
            Ok(Some(r))
        };
        match op {
            0 => bail!("native Adv05 error handler"),
            1 => self.vars.register_move(f, flags, long(b, 8)?)?,
            2 | 3 => self.vars.arithmetic(op, f, w(6)?, long(b, 8)?)?,
            4 => self.vars.set(w(6)?, w(4)?),
            5 => {
                let name = self.name(w(6)?, f & 1 != 0)?;
                let pos = [
                    self.vars.arg(s(8)?, f & 2 != 0),
                    self.vars.arg(s(10)?, f & 4 != 0),
                ];
                let ext = name
                    .rsplit_once('.')
                    .context("image extension")?
                    .1
                    .to_ascii_lowercase();
                let path = format!("__kaguya/{ext}/{name}");
                VfsPath::new(Mount::Asset, &path)?;
                self.vars.vectors.images = true;
                let images = h.image_metadata(self.id)?;
                self.wait = Wait::Image(self.pool.spawn(move |cancel| {
                    cancel.check()?;
                    let size = images.size(&path).with_context(|| path.clone())?;
                    Ok((name, path, pos, size))
                })?);
            }
            6 => {
                self.stage.images.remove(&self.name(w(6)?, f & 1 != 0)?);
            }
            7 => {
                let name = self.name(w(10)?, f != 0)?;
                let rect = self.stage.image(&name)?.rect;
                self.vars.set(w(6)?, rect[2]);
                self.vars.set(w(8)?, rect[3]);
            }
            8 => {
                self.vars.vectors.planes = true;
                self.stage.create(
                    w(4)?,
                    self.vars.arg(w(6)?, b[11] & 1 != 0),
                    self.vars.arg(w(8)?, b[11] & 2 != 0),
                )?
            }
            9 => self.stage.remove(w(4)?),
            10 => self.jump(long(b, 4)?)?,
            11..=16 => {
                if self.vars.compare(op, f, long(b, 8)?, long(b, 12)?) {
                    self.jump(long(b, 16)?)?
                }
            }
            17 | 18 => self.load(h, self.name(w(6)?, f != 0)?, op == 18)?,
            19 => self.ret()?,
            20 => {
                let frame = self.frames.last_mut().context("script")?;
                ensure!(frame.returns.len() < 1024, "local call depth");
                self.vars.vectors.returns = true;
                frame.returns.push(frame.pc);
                self.jump(long(b, 4)?)?;
            }
            21 => {
                let frame = self.frames.last_mut().context("script")?;
                frame.pc = frame.returns.pop().context("local return without call")?;
            }
            22 | 23 => {} // shared return-zero handler 410380
            24 => {
                if self.system[1] != 0 {
                    self.sound(h, 0, self.name(w(6)?, f & 2 != 0)?, f & 1 != 0)?
                }
            }
            25 => self.audio.stop(h, 0, 0.)?,
            26 => self.sound(
                h,
                1 + u32::try_from(self.vars.arg(w(6)?, f & 4 != 0))?,
                self.name(w(8)?, f & 2 != 0)?,
                f & 1 != 0,
            )?,
            27 => self
                .audio
                .stop(h, 1 + u32::try_from(self.vars.arg(w(6)?, f & 1 != 0))?, 0.)?,
            28 => {
                let channel = 1 + u32::try_from(self.vars.arg(w(6)?, f & 4 != 0))?;
                self.vars.set(
                    w(8)?,
                    (self.audio.is_pending(channel) || h.audio_playing(self.id, channel)?) as i32,
                );
            }
            29 => self.stage.publish(h, self.id)?,
            30 if s(6)? == -3 => {
                // 40D770 releases saved local banks and both fade surfaces.
                self.stage.release_shots();
                self.stage.clear(-3)?;
                self.vars.local.fill(0);
                let mut frame = self.frames.pop().context("empty script stack")?;
                frame.saved = None;
                self.frames.clear();
                self.frames.push(frame);
            }
            30 => {
                if let Some(area) = region(8, f, 1)? {
                    self.stage.erase(s(6)?, area)?
                } else {
                    self.stage.clear(s(6)?)?
                }
            }
            31 if s(4)? == -1 => self.stage.clear(-1)?,
            31 => self.stage.visible(s(4)?, b[6] != 0)?,
            32 if f != 2 => {
                let key = self.name(w(8)?, flags & 1 != 0)?;
                self.stage
                    .draw(s(6)?, &key, f == 0, region(10, flags, 2)?)?;
            }
            32 => self.stage.copy_plane(s(6)?, s(8)?, region(10, flags, 2)?)?,
            33 => {
                let pos = [
                    self.vars.arg(long(b, 8)?, f & 4 != 0),
                    self.vars.arg(long(b, 12)?, f & 8 != 0),
                ];
                if f & 1 == 0 {
                    self.stage.shift(s(6)?, pos)?
                } else {
                    let key = self.name(w(6)?, f & 2 != 0)?;
                    self.stage.image(&key)?.rect[..2].copy_from_slice(&pos)
                }
            }
            34 | 51 => {
                let (mode, at, amount) = if op == 34 {
                    ensure!(f < 12, "transition {f}");
                    (flags, 6, 10)
                } else {
                    (f, 8, 6)
                };
                let alpha = self.vars.arg(w(amount)?, mode & 4 != 0).clamp(0, 255) as u8;
                let (dst, src) = if mode & 1 != 0 {
                    (-1, None)
                } else {
                    (s(at)?, Some(self.name(w(at + 2)?, mode & 2 != 0)?))
                };
                let effect = if op == 34 {
                    Effect::Reveal(f, alpha)
                } else {
                    Effect::Fade(op, alpha)
                };
                self.wait =
                    Wait::Filter(
                        self.stage
                            .effect(h, self.id, Target::Plane(dst), src, effect)?,
                    );
            }
            35 | 36 => {
                let dest = match f {
                    0 => Target::Plane(s(6)?),
                    1 => Target::Image(self.name(w(6)?, flags & 1 != 0)?),
                    _ => bail!("effect target {f}"),
                };
                let effect = if op == 35 {
                    Effect::Blur(region(8, flags, 2)?)
                } else {
                    Effect::Alpha(self.vars.arg(w(8)?, flags & 2 != 0) as u8)
                };
                self.wait = Wait::Filter(self.stage.effect(h, self.id, dest, None, effect)?);
            }
            37 | 40 => {
                self.offset = if op == 37 {
                    long(b, 4)?
                } else {
                    self.vars.get(w(4)?)
                };
                self.message = self
                    .tables
                    .as_ref()
                    .context("text table")?
                    .message(self.offset)?;
            }
            38 => self.print(b)?,
            39 => self.vars.set(w(4)?, self.offset),
            41 => {
                if branch(
                    input.pointer_x != self.previous.pointer_x
                        || input.pointer_y != self.previous.pointer_y,
                ) {
                    self.jump(long(b, 8)?)?
                }
            }
            42 => {
                let key = match flags {
                    0 => buttons::MOUSE_LEFT,
                    1 => buttons::MOUSE_RIGHT,
                    _ => bail!("mouse button {flags}"),
                };
                let clicked = match b[6] {
                    0 => input.buttons_pressed & key != 0,
                    1 => self.previous.buttons_down & key != 0 && input.buttons_down & key == 0,
                    _ => bail!("mouse action"),
                };
                if branch(clicked) {
                    self.jump(long(b, 8)?)?
                }
            }
            43 => {
                let x = input.pointer_x;
                let y = input.pointer_y;
                let hit = if f & 2 != 0 {
                    self.stage.hit(&self.name(w(6)?, f & 4 != 0)?, x, y)?
                } else {
                    let a = self.vars.arg(w(6)?, f & 8 != 0);
                    let c = self.vars.arg(w(8)?, f & 16 != 0);
                    let width = self.vars.arg(w(10)?, f & 32 != 0);
                    let height = self.vars.arg(w(12)?, f & 64 != 0);
                    x >= a && x < a.saturating_add(width) && y >= c && y < c.saturating_add(height)
                };
                if branch(hit) {
                    self.jump(long(b, 16)?)?
                }
            }
            44 => {
                let code = self.vars.arg(w(6)?, f & 2 != 0);
                let key = match code {
                    1 => buttons::UP,
                    2 => buttons::DOWN,
                    3 => buttons::LEFT,
                    4 => buttons::RIGHT,
                    5 => buttons::ENTER | buttons::SPACE,
                    6 => buttons::CTRL,
                    0 => buttons::ESCAPE,
                    7..=86 => 0, // unbound logical key vectors in 419E60
                    _ => bail!("key {code}"),
                };
                let held = match flags {
                    0 => input.buttons_down,
                    1 => input.buttons_pressed,
                    _ => bail!("key action"),
                };
                if branch(held & key != 0) {
                    self.jump(long(b, 8)?)?
                }
            }
            45 | 46 => self.stage.capture(usize::from(op - 45), s(4)?)?,
            47 => self.stage.release_shots(),
            48 | 49 => {
                let a = self.vars.get(w(4)?).clamp(0, 255) as u8;
                self.wait = Wait::Filter(self.stage.effect(
                    h,
                    self.id,
                    Target::Plane(-1),
                    None,
                    Effect::Fade(op, a),
                )?);
            }
            50 => self
                .stage
                .blend(s(8)?, self.vars.arg(w(6)?, f & 1 != 0).clamp(0, 255) as u8)?,
            52 => {
                self.wait = Wait::Delay(u32::try_from(long(b, 4)?)?);
                return Ok(true);
            }
            53 => {
                self.wait = Wait::Halt;
                return Ok(true);
            }
            54 => return Ok(true),
            55 if f == 7 => self.gallery(h, b)?,
            55 => self.system(b)?,
            56 => self.slot(h, b)?,
            57 if f == 0 => {
                let handle = match h.open_text_input_session(
                    self.id,
                    TextInputSessionSpec {
                        capture: true,
                        cursor_area: Some([160, 206, 300, 28]),
                        ..Default::default()
                    },
                ) {
                    Ok(handle) => Some(handle),
                    Err(Error::Unsupported(_)) => None,
                    Err(e) => return Err(e.into()),
                };
                self.wait = Wait::Input(handle);
                self.edit(h, InputFrame::default())?;
                return Ok(true);
            }
            58 => {
                self.seed = self.seed.wrapping_mul(214013).wrapping_add(2531011);
                self.vars.set(w(4)?, ((self.seed >> 16) & 32767) as i32)
            }
            59 => {
                let n = self.vars.arg(s(6)?, f & 1 != 0);
                // 413880 maps signed -1/-2 to the standard arrow/wait.
                // The five resource cursors use the nearest host shape.
                let shape = match n as i16 {
                    -1 | 0 => "default",
                    -2 => "wait",
                    1 => "pointer",
                    2 => "move",
                    3 => "grabbing",
                    4 => "no_drop",
                    _ => bail!("invalid Adv05 cursor {n}"),
                };
                let command =
                    json!({"ui":[{"op":"set_cursor","cursor":{"kind":"standard","shape":shape}}]});
                h.submit_engine(self.id, 1, &serde_json::to_vec(&command)?)?;
            }
            60 => self.objects(h, input, f, flags, w(6)?)?,
            57 => bail!("invalid Adv05 input mode {f}"),
            _ => bail!("invalid Adv05 operation {op}"),
        }
        Ok(false)
    }
}
