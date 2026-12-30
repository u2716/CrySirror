// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::service::{AudioAsset, AudioParameters, AudioRequest, PcmBus};
use encoding_rs::{GBK, SHIFT_JIS};
use save::Request;

impl Vm {
    // MSC 0.48 scans to unread text. Compact skips all movies while
    // scanning; later builds stop on a mandatory movie (448DB0, 4519F0).
    fn begin_movie(&mut self, interruptible: bool) -> bool {
        if self.read_ahead && self.skip {
            if self.save.compact || interruptible {
                return false;
            }
            self.read_ahead = false;
            self.save.seen_only = false;
            self.skip = false;
        }
        true
    }
    pub(super) fn dialog_sprite(&self, id: i32) -> bool {
        self.bands
            .get(&7)
            .is_some_and(|r| (r[0].min(r[1])..=r[0].max(r[1])).contains(&id))
    }
    pub(super) fn close_dialog(&mut self) {
        if let Some(range) = self.bands.get(&7) {
            let lo = range[0].min(range[1]);
            let hi = range[0].max(range[1]);
            self.stage.sprites.retain(|i, _| !(lo..=hi).contains(i));
            self.handlers.retain(|(i, _), _| !(lo..=hi).contains(i));
        }
        self.dialog = false;
        self.save.confirm = None;
        self.focus = None;
        self.hover = None;
    }
    pub(super) fn set_disabled(&mut self, id: i32, disabled: bool) {
        let sprite = self.stage.sprites.entry(id).or_default();
        if sprite.disabled == disabled {
            return;
        }
        sprite.disabled = disabled;
        if disabled {
            if self.hover == Some(id) {
                self.hover = None
            }
            if self.focus == Some(id) {
                self.focus = None
            }
            if let Some(f) = self.handlers.get(&(id, 3)) {
                self.frames.push(f.clone())
            }
        }
    }
    fn current(&mut self) -> Result<&mut Frame> {
        self.frames.last_mut().context("no MSC context")
    }
    fn suspend_screen(&mut self, mode: i32) {
        use std::mem::take;
        if self.previous_screen.is_none() {
            let (depth, wait) = self
                .suspended
                .first()
                .copied()
                .unwrap_or((usize::from(self.state == 2), Wait::Input));
            self.frames.truncate(depth);
            self.previous_screen = Some(Screen {
                mode: self.state,
                wait,
                frames: take(&mut self.frames),
                sprites: take(&mut self.stage.sprites),
                handlers: take(&mut self.handlers),
                text: take(&mut self.stage.text),
                ruby: take(&mut self.stage.ruby),
                speaker: take(&mut self.stage.speaker),
                tracks: take(&mut self.tracks),
            });
        }
        self.dialog = false;
        self.suspended.clear();
        self.frames.clear();
        self.handlers.clear();
        self.stage.sprites.clear();
        self.stage.previews.clear();
        self.stage.overlay.clear();
        self.stage.font_position = None;
        self.state = mode;
        self.wait = Wait::Run;
        self.focus = None;
        self.hover = None;
        self.history_scroll = 0;
    }
    pub(super) fn resume_screen(&mut self) -> Result<()> {
        let old = self
            .previous_screen
            .take()
            .context("no suspended MSC screen")?;
        self.frames = old.frames;
        self.handlers = old.handlers;
        self.stage.sprites = old.sprites;
        self.stage.previews.clear();
        self.stage.overlay.clear();
        self.stage.font_position = None;
        self.stage.text = old.text;
        self.stage.ruby = old.ruby;
        self.stage.speaker = old.speaker;
        self.tracks = old.tracks;
        self.state = old.mode;
        self.wait = old.wait;
        self.dialog = false;
        self.suspended.clear();
        self.focus = None;
        self.hover = None;
        Ok(())
    }
    fn draw_history(&mut self) {
        self.stage.previews.clear();
        self.stage.overlay.clear();
        let Some(style) = self.bands.get(&18) else {
            return;
        };
        if self.save.compact && self.settings.get(&(24, 0)) == Some(&1) {
            if let Some((name, text, _)) = self.history.iter().rev().nth(self.history_scroll) {
                let [_, _, nx, ny, ns, ..] = self.stage.name;
                let [_, x, y, size, ..] = self.stage.message;
                self.stage.overlay.push((name.clone(), nx, ny, ns));
                self.stage.overlay.push((text.clone(), x, y, size));
            }
            return;
        }
        let count = style[0].clamp(1, 10) as usize;
        let end = self.history.len().saturating_sub(self.history_scroll);
        for j in 0..count {
            if let Some(&id) = self.buttons.get(&(4, j as i32 + 1)) {
                let muted = self
                    .history
                    .get(end.saturating_sub(count) + j)
                    .is_none_or(|(_, _, src)| src.is_none());
                if let Some(s) = self.stage.sprites.get_mut(&id) {
                    s.disabled = muted
                }
            }
        }
        for (i, (who, text, _)) in self.history[end.saturating_sub(count)..end]
            .iter()
            .enumerate()
        {
            let Some([_, nx, ny, x, y, ..]) = self.slot_layout.get(&(19, i as i32 + 1)).copied()
            else {
                continue;
            };
            self.stage.overlay.push((who.clone(), nx, ny, style[1]));
            self.stage.overlay.push((text.clone(), x, y, style[3]));
        }
    }
    fn mode(&mut self, mode: i32) -> Result<()> {
        if self
            .previous_screen
            .as_ref()
            .is_some_and(|old| mode == old.mode || mode == 100)
        {
            return self.resume_screen();
        }
        let route = self
            .routes
            .get(&mode)
            .with_context(|| format!("unbound MSC screen {mode}"))?
            .clone();
        if mode == 4 && (self.state == 4 || self.controls[1] == Some(false)) {
            return Ok(());
        }
        if matches!(mode, 4..=6) {
            self.suspend_screen(mode)
        } else {
            self.previous_screen = None;
        }
        self.frames.clear();
        self.wait = Wait::Run;
        self.state = mode;
        self.hover = None;
        self.focus = None;
        self.handlers.clear();
        self.tracks.clear();
        self.dialog = false;
        self.suspended.clear();
        self.stage.sprites.clear();
        self.stage.font_position = None;
        self.stage.previews.clear();
        self.stage.overlay.clear();
        self.stage.clear_message();
        self.stage.speaker.clear();
        self.enter(&route)
    }
    pub(super) fn execute(
        &mut self,
        op: msc::Op,
        input: InputFrame,
        config: &Config,
        audio: &mut PreparedAudioChannels,
        h: &mut dyn HostServices,
        client: ClientId,
    ) -> Result<()> {
        let (g, n) = (op.group, op.id);
        let mut args = Args::default();
        for (i, &value) in op.raw.iter().enumerate() {
            if (g, n, i) != (0, 0, 0) {
                args[i] = self.arg(value, input)?
            }
        }
        let [a, b, c, d, e, ..] = args;
        let enc = if self.gbk { GBK } else { SHIFT_JIS };
        let strings: Vec<_> = op
            .strings
            .iter()
            .map(|bytes| {
                enc.decode(bytes.split(|b| *b == 0).next().unwrap_or_default())
                    .0
                    .into_owned()
            })
            .collect();
        let path = strings.first().cloned().unwrap_or_default();
        if self.save.compact {
            if g == 2 || g == 4 || (g == 1 && n == 2) || (g == 0 && n == 23) {
                ensure!((1..=256).contains(&a), "invalid compact sprite {a}");
            }
            if (g, n) == (4, 0) {
                ensure!((0..=3).contains(&b), "invalid compact sprite event {b}");
            }
        }
        match (g, n) {
            (0, 0) => {
                let (bank, index) = op.raw[0];
                ensure!(
                    (1..=2).contains(&bank)
                        && (1..=if self.save.compact { 1024 } else { 1101 }).contains(&index),
                    "bad MSC destination"
                );
                let v = self.vars.entry((bank, index)).or_default();
                let prior = *v;
                *v = match b {
                    0 => c,
                    1 => v.wrapping_add(c),
                    2 => v.wrapping_sub(c),
                    _ => bail!("bad assignment {b}"),
                };
                self.save.dirty |= bank == 2 && *v != prior;
            }
            (0, 1) => {
                if match b {
                    0 => a == c,
                    1 => a != c,
                    2 => a < c,
                    3 => a > c,
                    _ => bail!("invalid comparison {b}"),
                } {
                    self.current()?.branch(d, e)?
                }
            }
            (0, 2..=4) => self.current()?.branch(i32::from(n) - 2, a)?,
            (0, 5) => {
                if !(self.save.compact && (self.skip || self.settings.get(&(19, 0)) == Some(&2))) {
                    self.wait = Wait::Time(self.clock + a.max(0) as u64, b != 0);
                }
            }
            (0, 6) => {
                self.frames.pop();
            }
            (0, 7) => {
                if (a == 2 || self.save.compact && a == 9) && !self.scenario.is_empty() {
                    let name = self.scenario.clone();
                    self.scenario.clear();
                    self.frames.clear();
                    self.dialog = false;
                    self.suspended.clear();
                    self.handlers.clear();
                    self.stage.sprites.clear();
                    self.stage.transition = None;
                    self.hover = None;
                    self.focus = None;
                    self.wait = Wait::Run;
                    self.state = 2;
                    self.enter(&name)?;
                    // 412B40 executes the registered setup before the pending scenario.
                    if self.save.compact {
                        self.auto = false;
                        self.skip = false;
                        self.save.seen_only = false;
                        if let Some(setup) = self.routes.get(&a).cloned() {
                            self.enter(&setup)?;
                        }
                    }
                } else if a == 10 {
                    let f = self
                        .callbacks
                        .get(&(27, 0))
                        .context("no configuration entry")?
                        .clone();
                    self.suspend_screen(10);
                    self.frames.push(f);
                } else {
                    self.mode(a)?
                }
            }
            (0, 8) => {
                let next = key(&path);
                ensure!(
                    self.scripts.contains_key(&self.asset_key(&next)),
                    "missing MSC {path}"
                );
                if self.state == 2 {
                    self.frames.clear();
                    self.suspended.clear();
                    self.enter(&next)?
                } else {
                    self.scenario = next
                }
            }
            (0, 9) => self.wait = Wait::Quit,
            (0, 10) => {
                if a == 0 && self.controls[0] == Some(false) {
                    return Ok(());
                }
                if a == 4
                    && !h
                        .storage(client)?
                        .exists(&VfsPath::new(Mount::Save, "scene100.dat")?)
                {
                    return Ok(());
                }
                self.dialog = true;
                self.auto = false;
                self.skip = false;
                let f = self
                    .callbacks
                    .get(&(12, a))
                    .with_context(|| format!("dialog {a}"))?
                    .clone();
                self.frames.push(f);
            }
            (0, 11) => self.close_dialog(),
            (0, 12) => {
                self.hidden = !self.hidden;
                self.stage.hide_text = self.hidden;
                self.show_dialogue(!self.hidden)
            }
            (0, 13) => {
                self.auto = !self.auto;
                self.skip = false;
            }
            (0, 14) => {
                self.read_ahead = false;
                self.skip = !self.skip;
                self.save.seen_only =
                    self.skip && self.save.compact && self.settings.get(&(4, 0)) == Some(&1);
                self.auto = false
            }
            (0, 15) if self.save.compact => self.open_options(h, client)?,
            (0, 15) => {
                let f = self
                    .callbacks
                    .get(&(27, 0))
                    .context("configuration script")?
                    .clone();
                self.suspend_screen(10);
                self.frames.push(f);
            }
            (0, 16 | 17) => {
                ensure!(
                    self.state == if n == 16 { 5 } else { 6 } && (1..=10).contains(&a),
                    "invalid slot/screen"
                );
                let slot = self.page * 10 + a - 1;
                let p = VfsPath::new(Mount::Save, &format!("scene{slot:03}.dat"))?;
                if n == 17 {
                    self.save.pending = Some(Request::Load(slot))
                } else if slot < 100 {
                    if h.storage(client)?.exists(&p) {
                        self.dialog = true;
                        self.save.confirm = Some(slot);
                        self.frames.push(
                            self.callbacks
                                .get(&(12, 3))
                                .context("overwrite dialog")?
                                .clone(),
                        );
                    } else {
                        self.save.pending = Some(Request::Write(slot, false))
                    }
                }
            }
            (0, 18) => {
                self.save.pending = Some(Request::Write(
                    self.save.confirm.take().context("no overwrite target")?,
                    false,
                ))
            }
            (0, 19) => {
                if self.state == 2 {
                    self.save.pending = Some(Request::Write(100, false))
                }
            }
            (0, 20) => self.save.pending = Some(Request::Load(100)),
            (0, 48) => {
                self.read_ahead = true;
                self.save.seen_only = true;
                self.skip = true;
                self.auto = false;
            }
            (0, 22) => {
                self.force_present = a == 0;
            }
            (0, 23)
                if self.save.compact && (self.skip || self.settings.get(&(19, 0)) == Some(&2)) =>
            {
                self.stage.finish(a)
            }
            (0, 23) => self.wait = Wait::Animation(a),
            (0, 32) => {
                ensure!((1..=8).contains(&a), "invalid track {a}");
                if !(1..=2048).contains(&b) {
                    self.tracks.remove(&a);
                } else {
                    let frame = self
                        .exports
                        .get(&b)
                        .with_context(|| format!("MSC export {b}"))?
                        .clone();
                    self.tracks.insert(
                        a,
                        Track {
                            frame,
                            wait: Wait::Run,
                            label: b,
                            flags: [c, d],
                            blocked: Default::default(),
                        },
                    );
                }
            }
            (0, 49) => {} // 4506D0 explicitly returns success without consuming operands.
            (0, 50) => {
                if self.state == 2 && !self.save.seen_only {
                    self.save.pending = Some(Request::Write(
                        if self.save.compact { 105 } else { 100 },
                        true,
                    ))
                }
            }
            (0, 51) => {
                if self.flags {
                    self.flags = false;
                    self.current()?.branch(0, a)?
                }
            }
            (0, 52) => {
                if a == 0 {
                    self.callbacks.remove(&(52, 0));
                } else {
                    let f = self.current()?.label(a)?;
                    self.callbacks.insert((52, 0), f);
                }
            }
            (0, 53) => {
                self.wait = if self.auto {
                    Wait::Time(self.clock + 1000, true)
                } else {
                    Wait::Message
                }
            }
            (0, 54) => self.wait = Wait::Time(self.clock + 16, a != 0),
            (0, 55) => {
                self.bands.insert(155, args);
                if a != 0 {
                    self.auto = false;
                    self.skip = false
                }
            }
            (1, 0) => {
                h.submit_engine(
                    client,
                    1,
                    &serde_json::to_vec(&json!({"ui":[{"op":"set_title","text":path}]}))?,
                )?;
                self.strings.insert((n, 0), strings);
            }
            (1, 1) => {
                self.routes.insert(a, path.clone());
                match a {
                    2 | 7 if self.save.compact => {}
                    2 | 3 | 10 => self.enter(&path)?,
                    7 => {
                        self.enter(&path)?;
                        self.frames.pop();
                    }
                    _ => {}
                }
            }
            (1, 2) => {
                ensure!((1..=310).contains(&a), "layer index {a}");
                self.layer = a
            }
            (1, 3) => {
                ensure!(
                    !self.save.compact || !self.strings.contains_key(&(3, 64)),
                    "compact speaker limit"
                );
                for name in strings[1].split('|') {
                    self.voices.insert(name.into(), strings[2].clone());
                }
                let i = self.strings.keys().filter(|(kind, _)| *kind == 3).count() as i32 + 1;
                self.strings.insert((n, i), strings);
            }
            (1, 13) => {
                ensure!(
                    a >= 1
                        && a <= if self.save.compact {
                            256
                        } else if self.stage.wide {
                            500
                        } else {
                            200
                        },
                    "invalid scene id {a}"
                );
                self.save.chapter = a - 1;
                self.save.names = [strings[0].clone(), strings[1].clone()];
            }
            (1, 4 | 11 | 21) => {
                self.strings.insert((n, a), strings);
            }
            (1, 26) => {
                if let Some(flag) = self.controls.get_mut(a as usize) {
                    *flag = Some(b != 0)
                }
            }
            (1, 5..=7 | 10 | 18) => {
                self.bands.insert(n, args);
                if n == 10 {
                    self.stage.cells = [a, b]
                }
            }
            (1, 8) => {
                self.stage
                    .colors
                    .insert(a, [b as u8, c as u8, d as u8, 255]);
            }
            (1, 9 | 24) => {
                self.strings.insert((n, 0), strings);
            }
            (1, 12 | 27) => {
                let f = self.current()?.label(b)?;
                self.callbacks.insert((n, a), f);
            }
            (1, 14 | 15 | 16 | 17) => match n {
                14 => {
                    self.slot_layout.insert((14, a), args);
                }
                15 => {
                    self.slot_layout.insert((15, 0), args);
                }
                16 => {
                    ensure!(
                        (0..=6).contains(&a) && (1..=11).contains(&b),
                        "invalid save field"
                    );
                    self.slot_layout.insert((a, b), args);
                }
                _ => {
                    ensure!((1..=12).contains(&a), "invalid save page");
                    self.page = a - 1;
                    for i in 1..=11 {
                        if let Some(&id) = self.buttons.get(&(3, i)) {
                            self.set_disabled(id, i == a)
                        }
                    }
                    if self.page < 11 {
                        self.save.pending = Some(Request::Page)
                    }
                }
            },
            (1, 19) => {
                self.slot_layout.insert((19, a), args);
                self.draw_history()
            }
            (1, 20) => {
                let size = self
                    .bands
                    .get(&18)
                    .map_or(1, |a| a[0].clamp(1, 10) as usize);
                let size = if self.save.compact && self.settings.get(&(24, 0)) == Some(&1) {
                    1
                } else {
                    size
                };
                self.history_scroll = self
                    .history_scroll
                    .saturating_add_signed(-(a as isize))
                    .min(self.history.len().saturating_sub(size));
                self.draw_history()
            }
            (1, 22) => {
                ensure!((1..=33).contains(&a), "invalid MSC index");
                self.preview_color = a;
            }
            (1, 25 | 31) => {
                // Project desktop choices into the client save namespace, never the user's OS.
                let source = if n == 25 { &strings[0] } else { &strings[2] };
                let asset = config
                    .assets
                    .get(&self.asset_key(source))
                    .context("missing desktop item")?
                    .clone();
                let leaf = key(source).rsplit('/').next().unwrap_or("").to_owned();
                ensure!(
                    !leaf.is_empty() && !leaf.contains(':'),
                    "bad desktop filename"
                );
                let (dest, meta) = if n == 25 {
                    ensure!((0..=2).contains(&b), "bad wallpaper style");
                    (
                        format!("Wallpaper/{leaf}"),
                        json!({"style":(["center","tile","stretch"][b as usize])}),
                    )
                } else {
                    (
                        format!("Sounds/{leaf}"),
                        json!({"event":strings[0],"scheme":strings[1]}),
                    )
                };
                self.save.pending = Some(Request::Export(asset, dest, serde_json::to_vec(&meta)?));
            }
            (1, 23) => {
                self.mount_volume(&config.assets, &path, &strings[1]);
            }
            (1, 28) => {
                self.save.dirty = true;
                self.settings
                    .insert((a, if matches!(a, 16 | 17) { b } else { 0 }), c);
                if a == 20 {
                    self.refresh_options();
                }
                if (8..=17).contains(&a) {
                    for &channel in self.audio_paths.keys().filter(|&&id| id < 10) {
                        audio.gain(h, channel, self.level(channel), 0.)?;
                    }
                }
            }
            (1, 29) => {
                if a == 0 {
                    self.stage.font_position = None
                } else {
                    let mut aliases = h.font_library(client)?.aliases()?;
                    let current = self.stage.fonts.first().map_or("default", String::as_str);
                    aliases.sort_by_key(|alias| alias != current);
                    self.stage.fonts = aliases;
                    self.stage.font_position = Some([b, c]);
                }
            }
            (1, 30) => {
                let index = self.strings.keys().filter(|(kind, _)| *kind == 30).count() as i32;
                self.strings.insert((n, index), strings);
            }
            (2, _) => {
                if self
                    .active_track
                    .as_ref()
                    .is_some_and(|blocked| blocked.contains(&a))
                {
                    return Ok(());
                }
                if n == 0 && self.active_track.is_none() {
                    ensure!((1..=310).contains(&a), "invalid sprite {a}");
                    for t in self.tracks.values_mut() {
                        t.blocked.insert(a);
                    }
                }
                if n == 0 {
                    self.handlers.retain(|(slot, _), _| *slot != a)
                }
                let mut args = args;
                if self.save.compact && (self.skip || self.settings.get(&(19, 0)) == Some(&2)) {
                    match n {
                        8 | 11 => args[3] = 0,
                        9 => args[5] = 0,
                        10 | 16 | 17 => args[2] = 0,
                        _ => {}
                    }
                }
                let path = if matches!(n, 0 | 20 | 22) {
                    self.asset_key(&path)
                } else {
                    path
                };
                self.stage.image(n, args, path, self.clock)?;
            }
            (3, 2) => self.stage.tone = a,
            (3, 3) => {
                let interruptible = b != 0;
                if !self.begin_movie(interruptible) {
                    return Ok(());
                }
                let asset = config
                    .assets
                    .get(&self.asset_key(&path))
                    .with_context(|| format!("missing movie {path}"))?;
                let movie = h.media_request(
                    client,
                    crysirror_core::service::MediaRequest::Play {
                        id: 1,
                        asset: asset.clone(),
                        looping: false,
                        audio: true,
                        gain: 1.,
                    },
                )?;
                self.stage.movie = Some((movie.relative().into(), interruptible));
                self.wait = Wait::Movie;
            }
            (3, 0 | 1) => {
                let (duration, keep) = if n == 0 { (c, d) } else { (b, c) };
                if keep == 0 {
                    self.show_dialogue(false)
                }
                let bypass = self.skip || self.settings.get(&(19, 0)) == Some(&2);
                if duration > 0 && !bypass {
                    ensure!(duration <= 600_000, "MSC transition too long");
                    let rule = if n == 0 && matches!(a, 2 | 46) {
                        let name = self.asset_key(&path);
                        config.assets.contains_key(&name).then_some(name)
                    } else {
                        None
                    };
                    let effect = transition::Transition::new(
                        self.clock,
                        duration as u64,
                        self.save.compact,
                        n,
                        a,
                        rule,
                    );
                    self.wait = Wait::Time(effect.end, false);
                    self.stage.transition = Some(effect);
                } else {
                    self.stage.transition = None;
                }
            }
            (4, 0) => {
                ensure!((0..=4).contains(&b), "invalid event {b}");
                let f = self.current()?.label(c)?;
                self.handlers.insert((a, b), f);
            }
            (4, 1) => self.set_disabled(a, b != 0),
            (4, 2..=4) => {
                ensure!(
                    (1..=310).contains(&a)
                        && match n {
                            2 => (0..=9).contains(&b),
                            3 => (1..=11).contains(&b),
                            _ => (1..=10).contains(&b),
                        },
                    "bad button binding"
                );
                self.buttons.insert((n, b), a);
            }
            (5, 0) => {
                self.hidden = false;
                self.lines += 1;
                self.stage.backdrop = None;

                if self.history.len() >= 256 {
                    self.history.remove(0);
                }
                self.stage.speaker.clear();
                let seen = self.save.mark(a);
                self.stage.read_color =
                    seen && self.save.compact && self.settings.get(&(7, 0)) == Some(&1);
                if self.save.seen_only && !seen {
                    self.read_ahead = false;
                    self.save.seen_only = false;
                    self.skip = false
                }
                let mut path = path;
                for (_, pair) in self.strings.range((30, 0)..=(30, 99)) {
                    if !pair[0].is_empty() && path.contains(&pair[0]) {
                        ensure!(
                            path.len().saturating_add(
                                path.matches(&pair[0])
                                    .count()
                                    .saturating_mul(pair[1].len().saturating_sub(pair[0].len()))
                            ) <= 65536,
                            "MSC replacement limit"
                        );
                        path = path.replace(&pair[0], &pair[1])
                    }
                }
                self.save.raw = path.clone();
                if self.bands.get(&55).is_some_and(|a| a[0] != 0) {
                    ensure!(
                        self.save.page_text.len() < 50,
                        "MSC page exceeds 50 messages"
                    );
                    self.save
                        .page_text
                        .push((a, path.clone(), self.story_voice.clone()));
                } else {
                    self.save.page_text.clear();
                }
                let previous = if self.bands.get(&55).is_some_and(|a| a[0] != 0) {
                    std::mem::take(&mut self.stage.text)
                } else {
                    self.stage.ruby.clear();
                    String::new()
                };
                self.stage.reveal = None;
                self.stage.text = path.replace("\\n", "\n");
                if let Some(delims) = self.strings.get(&(9, 0))
                    && !delims[1].is_empty()
                    && let Some((who, speech)) = self
                        .stage
                        .text
                        .strip_prefix(&delims[0])
                        .and_then(|s| s.split_once(&delims[1]))
                {
                    self.stage.speaker = who.into();
                    self.stage.text = speech.into();
                }
                if self.audio_paths.contains_key(&1) {
                    audio.gain(h, 1, self.level(1), 0.)?
                }
                self.parts = self.message_parts(&self.stage.text);
                self.history.push((
                    self.stage.speaker.clone(),
                    self.parts.iter().map(|p| p.text.as_str()).collect(),
                    self.story_voice.take(),
                ));
                self.show_dialogue(true);
                self.stage.text = previous;
                self.reveal_part()?;
                if let Some(&id) = self.buttons.get(&(2, 5)) {
                    let mute = self.history.last().is_none_or(|(_, _, src)| src.is_none());
                    if let Some(s) = self.stage.sprites.get_mut(&id) {
                        s.disabled = mute
                    }
                }
                if let Some(f) = self.callbacks.get(&(54, 1)) {
                    if !matches!(self.wait, Wait::Run) {
                        self.suspended.push((self.frames.len(), self.wait));
                        self.wait = Wait::Run
                    }
                    self.frames.push(f.clone())
                }
            }
            (5, 1) => {
                self.stage.message = args;
                self.bands.insert(51, args);
            }
            (5, 2) => self.stage.name = args,
            (5, 3) => {
                self.bands.insert(53, args);
            }
            (5, 4) => {
                for (slot, label) in [a, b].into_iter().enumerate() {
                    let f = self.current()?.label(label)?;
                    self.callbacks.insert((54, slot as i32), f);
                }
            }
            (5, 5 | 7) => {
                self.bands.insert(50 + n, args);
                if n == 7 {
                    self.stage.alignment = [a == 1, b == 1]
                }
            }
            (5, 6) => {
                if self.bands.get(&55).is_some_and(|a| a[0] != 0) {
                    self.save.page_text.clear();
                    self.stage.clear_message();
                    self.stage.speaker.clear();
                    self.parts.clear()
                }
            }
            (6, 14) => {
                ensure!(self.cues.len() < 50, "too many audio cues");
                let f = self.current()?.label(b)?;
                self.cues.push((a, f));
            }
            (6, 15..=22) => {
                // 451E80. BGM, current voice, indexed SE and all voices.
                let (ch, percent, ms) = match n {
                    15 | 16 => (0, a, if n == 16 { b } else { 0 }),
                    17 | 18 => (1, a, if n == 18 { b } else { 0 }),
                    19 | 20 => {
                        ensure!((1..=8).contains(&a), "SE gain index {a}");
                        (a as u32 + 1, b, if n == 20 { c } else { 0 })
                    }
                    _ => (11, a, if n == 22 { b } else { 0 }),
                };
                self.gains.insert(ch, (percent as f32 / 100.).clamp(0., 1.));
                let actual = if ch == 11 { 1 } else { ch };
                if self.audio_paths.contains_key(&actual) {
                    audio.gain(h, actual, self.level(actual), ms.max(0) as f32)?
                }
            }
            (6, _) => self.sound(n, args, path, config, audio, h)?,
            _ => bail!("unsupported MSC command {g}.{n}"),
        }
        Ok(())
    }
    pub(super) fn show_dialogue(&mut self, on: bool) {
        self.stage.hide_text = !on;
        if let Some(band) = self.bands.get(&5) {
            for (_, s) in self
                .stage
                .sprites
                .range_mut(band[0].min(band[1])..=band[0].max(band[1]))
            {
                if band[0].abs_diff(band[1]) < 310 && !s.asset.is_empty() {
                    s.visible = on
                }
            }
        }
        let m = self.stage.message[0];
        let [name, frame, ..] = self.stage.name;
        for (id, visible) in [
            (m, on),
            (m.saturating_add(1), on),
            (name, on && !self.stage.speaker.is_empty()),
            (frame, on && !self.stage.speaker.is_empty()),
        ] {
            if m > 0
                && let Some(s) = self.stage.sprites.get_mut(&id)
            {
                s.visible = visible
            }
        }
    }
    pub(super) fn level(&self, ch: u32) -> f32 {
        let gain = |id| self.gains.get(&id).copied().unwrap_or(1.);
        // 454F90 combines master, bus and (for voice) speaker levels.
        let get = |id, index, default| self.settings.get(&(id, index)).copied().unwrap_or(default);
        let volume = |id, index| (get(id, index, 10).clamp(-1, 10) + 1) as f32;
        let bus = match ch {
            0 => 14,
            1 => 10,
            _ => 12,
        };
        if get(8, 0, 1) == 0 || get(bus, 0, 1) == 0 {
            return 0.;
        }
        let actor = if ch == 1 && !self.stage.speaker.is_empty() {
            self.strings
                .range((3, 1)..=(3, 64))
                .find_map(|(&(_, n), s)| {
                    s[1].split('|')
                        .any(|name| name == self.stage.speaker)
                        .then_some(n)
                })
        } else {
            None
        };
        if let Some(n) = actor
            && get(16, n, 1) == 0
        {
            return 0.;
        }
        let factor = volume(9, 0) * volume(bus + 1, 0) * actor.map_or(11., |n| volume(17, n));
        if factor <= 0. {
            return 0.;
        }
        let value = if ch == 1 {
            0.65 + factor * 0.00035
        } else {
            0.55 + factor * 0.00045
        };
        value.min(1.) * gain(ch) * if ch == 1 { gain(11) } else { 1. }
    }
    pub(super) fn sound(
        &mut self,
        n: u8,
        [a, b, c, d, ..]: Args,
        path: String,
        config: &Config,
        audio: &mut PreparedAudioChannels,
        h: &mut dyn HostServices,
    ) -> Result<()> {
        let effect = || -> Result<u32> {
            ensure!((1..=8).contains(&a), "bad SE {a}");
            Ok(a as u32 + 1)
        };
        if n <= 1 {
            self.cues.clear()
        }
        let (channel, src, looping, bus) = match n {
            0 => {
                if self.audio_paths.get(&0) == Some(&path) {
                    return Ok(());
                }
                (0, path, b != 0, PcmBus::Music)
            }
            1 | 3 | 6 => {
                let ch = match n {
                    1 => 0,
                    3 => 1,
                    _ => effect()?,
                };
                if ch == 1 {
                    self.pending_voices.clear();
                    self.story_voice = None;
                }
                self.audio_paths.remove(&ch);
                audio.stop(h, ch, if n == 1 { a.max(0) as f32 } else { 0. })?;
                return Ok(());
            }
            2 => {
                self.story_voice = Some(path.clone());
                (1, path, false, PcmBus::Voice)
            }
            7 | 8 => {
                let idx = if n == 7 {
                    self.history.len().saturating_sub(1)
                } else {
                    let count = self
                        .bands
                        .get(&18)
                        .map_or(1, |s| s[0].clamp(1, 10) as usize);
                    self.history
                        .len()
                        .saturating_sub(self.history_scroll + count)
                        .saturating_add(a.saturating_sub(1) as usize)
                };
                let Some((_, _, Some(src))) = self.history.get(idx) else {
                    return Ok(());
                };
                (1, src.clone(), false, PcmBus::Voice)
            }
            4 => {
                self.strings.insert((64, a), vec![path]);
                return Ok(());
            }
            5 => (
                effect()?,
                self.strings.get(&(64, a)).context("unbound sound")?[0].clone(),
                b != 0,
                PcmBus::Sfx,
            ),
            9 => {
                ensure!((1..=8).contains(&a), "bad audio wait");
                self.wait = Wait::Audio(effect()?);
                return Ok(());
            }
            10 => {
                ensure!(self.pending_voices.len() < 10, "voice queue full");
                self.pending_voices.push_back(path);
                return Ok(());
            }
            11 | 12 => {
                let (kind, idx) = if n == 11 { (4, 0) } else { (3, 2) };
                let name = self.strings.get(&(kind, a)).context("audio preview")?[idx].clone();
                (10, name, false, PcmBus::Sfx)
            }
            13 => {
                self.audio_paths.remove(&10);
                self.loops.remove(&10);
                audio.stop(h, 10, 0.)?;
                return Ok(());
            }
            _ => bail!("unsupported audio 6.{n}"),
        };
        let Some(real) = config.assets.get(&self.asset_key(&src)) else {
            bail!("missing audio {src}")
        };
        let path = VfsPath::new(Mount::Asset, real)?;
        audio.begin(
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
        if n == 0 && c > 0 {
            audio.gain(h, channel, 0., 0.)?;
            audio.gain(h, channel, self.level(channel), c as f32)?
        } else if channel < 10 && self.level(channel) != 1. {
            audio.gain(h, channel, self.level(channel), 0.)?
        }
        if matches!(n, 11 | 12) {
            let factor = if n == 12 {
                (b + 1) as f32 * (c + 1) as f32 * (d + 1) as f32
            } else {
                (b + 1) as f32 * (c + 1) as f32 * 11.
            };
            audio.gain(
                h,
                channel,
                if factor == 0. {
                    0.
                } else {
                    (0.65 + 0.00035 * factor).clamp(0., 1.)
                },
                0.,
            )?
        }
        self.loops.insert(channel, looping);
        self.audio_paths.insert(channel, src);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movie_policy_distinguishes_read_ahead_from_user_skip() {
        for compact in [true, false] {
            let mut v = Vm::default();
            v.save.compact = compact;
            v.skip = true;
            assert!(v.begin_movie(true));
            v.read_ahead = true;
            v.save.seen_only = true;
            assert!(!v.begin_movie(true));
            assert_eq!(v.begin_movie(false), !compact);
            assert_eq!(v.skip, compact);
            assert_eq!(v.save.seen_only, compact);
        }
        let mut v = Vm::default();
        for allowed in [false, true] {
            v.stage.movie = Some(("movie".into(), allowed));
            assert!(!v.stage.can_interrupt_movie(0));
            assert_eq!(v.stage.can_interrupt_movie(buttons::MOUSE_LEFT), allowed);
        }
    }
    #[test]
    fn font_click_and_escape_restore_suspended_dialogue() -> Result<()> {
        let mut vm = Vm {
            state: 2,
            ..Vm::default()
        };
        vm.stage.text = "first".into();
        vm.parts = message::parts("second", 20);
        vm.suspended.push((0, Wait::Message));
        vm.suspend_screen(10);
        vm.stage.font_position = Some([20, 30]);
        vm.stage.fonts = vec!["default".into(), "alt".into()];
        vm.wait = Wait::Input;
        vm.input(InputFrame {
            buttons_pressed: buttons::MOUSE_LEFT,
            pointer_x: 25,
            pointer_y: 35,
            ..Default::default()
        })?;
        assert_eq!(vm.stage.fonts[0], "alt");
        assert_eq!(vm.state, 10);
        vm.input(InputFrame {
            buttons_pressed: buttons::ESCAPE,
            ..Default::default()
        })?;
        assert_eq!(vm.state, 2);
        assert!(vm.stage.font_position.is_none());
        assert!(matches!(vm.wait, Wait::Message));
        assert_eq!(vm.stage.text, "first");
        vm.input(InputFrame {
            buttons_pressed: buttons::ENTER,
            ..Default::default()
        })?;
        assert_eq!(vm.stage.text, "firstsecond");
        Ok(())
    }

    #[test]
    fn inline_calls_keep_the_parent_pc_and_its_own_return_stack() -> Result<()> {
        let mut data = vec![
            0, 0, 23, 0, 0, 0, 9, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0,
        ];
        data.extend([0, 6, 0, 4]);
        let mut vm = Vm::default();
        vm.scripts
            .insert("test".into(), Script::parse("test".into(), data)?);
        vm.enter("test")?;
        vm.frames[0].stack.push(2);
        vm.parts = message::parts("x[,*1,,]_ny", 20);
        vm.reveal_part()?;
        assert_eq!(vm.stage.text, "x");
        assert!(matches!(vm.suspended.as_slice(), [(1, Wait::Message)]));
        assert!(matches!(vm.wait, Wait::Run));
        assert_eq!(vm.frames.len(), 2);
        assert_eq!(vm.frames[0].pc, 0);
        assert_eq!(vm.frames[0].stack, [2]);
        assert!(vm.frames[1].inline);
        assert!(vm.frames[1].stack.is_empty());
        assert_eq!(vm.frames[1].pc, 2);
        Ok(())
    }

    #[test]
    fn bus_and_speaker_settings_compose_with_script_gains() {
        let mut vm = Vm::default();
        vm.gains.insert(11, 0.5);
        vm.gains.insert(1, 0.6);
        vm.gains.insert(2, 0.4);
        assert_eq!(vm.level(1), 0.3);
        vm.settings.insert((12, 0), 0);
        assert_eq!(vm.level(2), 0.);
        vm.stage.speaker = "B".into();
        vm.strings.insert(
            (3, 1),
            vec!["speaker".into(), "A|B".into(), "test.ogg".into()],
        );
        vm.settings.insert((16, 1), 0);
        assert_eq!(vm.level(1), 0.);
        assert_eq!(vm.level(0), 1.);
        vm.settings.insert((8, 0), 0);
        assert_eq!(vm.level(0), 0.);
    }
    #[test]
    fn disabled_controls_and_modal_input_do_not_advance_dialogue() -> Result<()> {
        let mut vm = Vm::default();
        vm.wait = Wait::Message;
        vm.dialog = true;
        vm.bands.insert(7, [301, 310, 0, 0, 0, 0, 0, 0]);
        vm.stage.sprites.entry(301).or_default();
        vm.set_disabled(2, true);
        vm.input(InputFrame {
            buttons_pressed: buttons::MOUSE_LEFT,
            ..Default::default()
        })?;
        assert!(matches!(vm.wait, Wait::Message));
        vm.input(InputFrame {
            buttons_pressed: buttons::ESCAPE,
            ..Default::default()
        })?;
        assert!(!vm.dialog);
        assert!(!vm.stage.sprites.contains_key(&301));
        assert!(vm.stage.sprites[&2].disabled);
        Ok(())
    }
}
