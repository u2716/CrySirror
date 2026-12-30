// SPDX-License-Identifier: MPL-2.0
use super::*;
use buttons::*;
use crysirror_core::service::ClientStorage;

fn slot(b: &Book, kind: &str) -> Result<VfsPath> {
    Ok(VfsPath::new(
        Mount::Save,
        &format!("yuuki-{}-{kind}.json", &b.revision[..20]),
    )?)
}
fn read(store: &dyn ClientStorage, p: &VfsPath) -> Result<Option<Vec<u8>>> {
    let Some(m) = store.metadata(Mount::Save, p.relative())? else {
        return Ok(None);
    };
    ensure!(
        m.size.is_some_and(|n| n <= MAX_SAVE as u64),
        "oversized bookmark"
    );
    Ok(Some(store.read(p)?))
}
fn save(store: &dyn ClientStorage, b: &Book, s: &State) -> Result<()> {
    s.validate(b)?;
    let data = serde_json::to_vec(s)?;
    ensure!(data.len() <= MAX_SAVE, "oversized bookmark");
    Ok(store.write_atomic(&slot(b, "bookmark")?, &data)?)
}
fn persistent(store: &dyn ClientStorage, b: &Book, s: &State) -> Result<()> {
    let data: Map<i32> = s
        .counters
        .iter()
        .filter(|(k, _)| b.counters[*k].shared)
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    Ok(store.write_atomic(&slot(b, "system")?, &serde_json::to_vec(&data)?)?)
}
fn play(
    h: &mut dyn HostServices,
    a: &mut PreparedAudioChannels,
    ch: u32,
    file: &str,
    fade: u32,
) -> Result<()> {
    let music = ch != 1;
    a.begin(
        h,
        AudioRequest::PlayAsset {
            channel: ch,
            source: AudioAsset {
                path: VfsPath::new(Mount::Asset, file)?,
                frame_limit: None,
            },
            intro: None,
            parameters: AudioParameters {
                bus: if music { PcmBus::Music } else { PcmBus::Sfx },
                looping: music,
                fade_ms: fade as f32,
                ..Default::default()
            },
        },
    )?;
    Ok(())
}
fn restore_sound(
    h: &mut dyn HostServices,
    a: &mut PreparedAudioChannels,
    b: &Book,
    s: &State,
) -> Result<()> {
    a.shutdown(h)?;
    for (key, file) in &s.tracks {
        play(h, a, key.parse()?, b.path(file), 0)?
    }
    Ok(())
}
fn title(
    h: &mut dyn HostServices,
    a: &mut PreparedAudioChannels,
    b: &Book,
    s: &mut State,
) -> Result<()> {
    s.mode = Mode::Title;
    s.window = None;
    s.link_window = None;
    s.page();
    s.bg = b.cover.clone();
    s.fills.clear();
    s.sprites.clear();
    s.tracks.clear();
    s.remaining = 0;
    s.focus = 0;
    if !b.music.is_empty() {
        s.tracks.insert(
            if b.music.ends_with(".mid") { "0" } else { "2" }.into(),
            b.music.clone(),
        );
    }
    restore_sound(h, a, b, s)
}
fn select(
    input: InputFrame,
    moved: bool,
    count: usize,
    rows: Option<view::Rows>,
    focus: &mut usize,
) -> bool {
    let p = input.buttons_pressed;
    if p & UP != 0 {
        *focus = (*focus + count - 1) % count
    }
    if p & DOWN != 0 {
        *focus = (*focus + 1) % count
    }
    if moved || p & MOUSE_LEFT != 0 {
        for i in 0..count {
            let [x, y, w, h] = view::row(rows, count, i);
            // 4895C1 indexes menu rows from top minus one sixth of a line.
            let hit = if rows.is_some() {
                let top = y - h / 6;
                (top..top + h).contains(&input.pointer_y)
            } else {
                (x..x + w).contains(&input.pointer_x) && (y..y + h).contains(&input.pointer_y)
            };
            if hit {
                *focus = i;
                return p & (MOUSE_LEFT | ENTER | SPACE) != 0;
            }
        }
    }
    p & (ENTER | SPACE) != 0
}
// Both axes halve the image extent before subtracting it from the centre.
pub(crate) fn origin(screen: i32, image: i32, anchor: u8) -> i32 {
    match anchor {
        0 => 0,
        1 => screen / 2 - image / 2,
        _ => screen - image,
    }
}
fn copy_shared(b: &Book, from: &State, to: &mut State) {
    for (k, c) in &b.counters {
        if c.shared {
            to.counters.insert(k.clone(), from.counters[k]);
        }
    }
}
impl Player {
    fn boot(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        if let Some(task) = self.task.as_mut() {
            if let Some((book, mut state, bookmark)) = task.try_take()? {
                self.display.init(h, self.id)?;
                if state.mode == Mode::Title {
                    title(h, &mut self.audio, &book, &mut state)?
                }
                state.rng = (h.now_ms() as u32).wrapping_add(1);
                self.game = Some((book, state));
                self.bookmark = bookmark;
                self.task = None;
                return Ok(true);
            }
        } else {
            let store = h.storage(self.id)?;
            let path = self.path.clone();
            self.task = Some(self.pool.spawn(move |cancel| {
                let source = store.open_asset(&path)?;
                let bytes = crysirror_resource::io::read_all_checked(&*source, MAX_WORK, &|| {
                    cancel.check()
                })?;
                let mut b = if path.relative().to_ascii_lowercase().ends_with(".ynw") {
                    Book::parse_alpha(&bytes)?
                } else {
                    Book::parse(&bytes)?
                };
                cancel.check()?;
                b.resolve(&*store)?;
                let mut state = State::new(&b);
                if let Some(data) = read(&*store, &slot(&b, "system")?)? {
                    let vars: Map<i32> = serde_json::from_slice(&data)?;
                    for (name, value) in vars {
                        if b.counters
                            .get(&name)
                            .is_some_and(|c| c.shared && (c.min..=c.max).contains(&value))
                        {
                            state.counters.insert(name, value);
                        }
                    }
                }
                let bookmark = read(&*store, &slot(&b, "bookmark")?)?
                    .map(|bytes| -> Result<State> {
                        let s: State = serde_json::from_slice(&bytes)?;
                        s.validate(&b)?;
                        Ok(s)
                    })
                    .transpose()?;
                Ok((b, state, bookmark))
            })?);
        }
        Ok(false)
    }
    pub fn tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        let now = h.now_ms();
        let next = VmYield::WaitUntil(now.saturating_add(1));
        if self.game.is_none() && !self.boot(h)? {
            return Ok(next);
        }
        let dt = now
            .saturating_sub(self.last.replace(now).unwrap_or(now))
            .min(u32::MAX as u64) as u32;
        let (b, s) = self.game.as_mut().unwrap();
        if let Some(e) = self.audio.poll(h)?.first() {
            bail!("audio preparation {e:?}")
        }
        if self.resume {
            restore_sound(h, &mut self.audio, b, s)?;
            self.resume = false;
        }
        if self.loading && input.buttons_pressed != 0 {
            self.queued = Some(input)
        }
        let input = if self.loading {
            InputFrame::default()
        } else {
            self.queued.take().unwrap_or(input)
        };
        self.loading = false;
        let p = input.buttons_pressed;
        let moved = self.previous.replace((input.pointer_x, input.pointer_y))
            != Some((input.pointer_x, input.pointer_y));
        let confirm = p & (ENTER | SPACE | MOUSE_LEFT) != 0;
        let mut request_save = p & F5 != 0;
        let mut request_load = p & F9 != 0;
        let mut run = false;
        let skip = input.buttons_down & CTRL != 0;
        let mut reveal = false;
        if p & (MOUSE_RIGHT | ESCAPE) != 0 && !matches!(s.mode, Mode::Title | Mode::Logo) {
            self.menu = if self.menu.is_some() { None } else { Some(0) }
        } else if let Some(focus) = self.menu.as_mut() {
            let n = if self.bookmark.is_some() { 4 } else { 3 };
            if select(input, moved, n, None, focus) {
                match *focus {
                    0 => (),
                    1 => request_save = true,
                    2 if n == 4 => request_load = true,
                    _ => title(h, &mut self.audio, b, s)?,
                }
                self.menu = None
            }
        } else {
            match s.mode {
                Mode::Logo => {
                    s.remaining = s.remaining.saturating_sub(dt);
                    if confirm || s.remaining == 0 {
                        title(h, &mut self.audio, b, s)?
                    }
                }
                Mode::Title | Mode::Choice => {
                    let is_title = s.mode == Mode::Title;
                    let n = view::options(b, s, None, self.bookmark.is_some()).len();
                    if select(input, moved, n, s.choice_rows(b), &mut s.focus) {
                        if is_title && s.focus + 1 == n {
                            self.audio.shutdown(h)?;
                            return Ok(VmYield::Halted);
                        }
                        if is_title && s.focus == 1 {
                            request_load = true
                        } else {
                            if is_title {
                                self.audio.shutdown(h)?;
                                s.tracks.clear();
                                s.start(b)?
                            } else {
                                let links = s.links(b);
                                s.enter(b, &links[s.focus].target)?
                            }
                            if !b.click.is_empty() {
                                play(h, &mut self.audio, 1, b.path(&b.click), 0)?
                            }
                            run = true;
                        }
                    }
                }
                Mode::Click | Mode::Page => {
                    if confirm || skip {
                        if s.mode == Mode::Page {
                            s.page()
                        }
                        s.mode = Mode::Read;
                        s.remaining = 0;
                        run = true;
                    }
                }
                Mode::Delay => {
                    s.remaining = s.remaining.saturating_sub(dt);
                    if s.remaining == 0 || skip {
                        s.remaining = 0;
                        s.mode = Mode::Read;
                        run = true;
                    }
                }
                Mode::Read => {
                    reveal = confirm;
                    run = true;
                }
                Mode::End => {
                    if confirm {
                        title(h, &mut self.audio, b, s)?
                    }
                }
            }
        }
        if request_load && let Some(mut saved) = self.bookmark.clone() {
            copy_shared(b, s, &mut saved);
            *s = saved;
            self.menu = None;
            restore_sound(h, &mut self.audio, b, s)?;
            run = false;
        } else if request_save && !matches!(s.mode, Mode::Title | Mode::Logo) {
            save(&*h.storage(self.id)?, b, s)?;
            self.bookmark = Some(s.clone());
            self.menu = None;
        }
        if run {
            self.loading = execute(
                b,
                s,
                &mut self.audio,
                &mut self.display,
                h,
                self.id,
                budget,
                dt,
                skip,
                reveal,
            )
            .with_context(|| format!("{} instruction {}", s.node, s.pc))?;
        }
        self.display
            .publish(h, self.id, b, s, self.menu, self.bookmark.is_some())?;
        Ok(next)
    }
}

fn image_rect(
    view: &mut view::Display,
    h: &mut dyn HostServices,
    id: ClientId,
    path: &str,
    vert: u8,
    horiz: u8,
) -> Result<Option<[i32; 4]>> {
    if view.images.is_none() {
        view.images = Some(h.image_metadata(id)?);
    }
    let meta = view.images.as_ref().unwrap();
    if !meta.prepare_metadata(path)? {
        return Ok(None);
    }
    let [w, ht] = meta.size(path)?;
    ensure!(
        (1..=16384).contains(&w) && (1..=16384).contains(&ht),
        "invalid sprite size"
    );
    Ok(Some([
        origin(640, w as i32, horiz),
        origin(480, ht as i32, vert),
        w as i32,
        ht as i32,
    ]))
}
fn ready_panel(
    panel: &mut state::Panel,
    b: &Book,
    view: &mut view::Display,
    h: &mut dyn HostServices,
    id: ClientId,
) -> Result<bool> {
    let w = &b.windows[&panel.name];
    if w.file.is_empty() || panel.image.is_some() {
        return Ok(true);
    }
    panel.image = image_rect(view, h, id, b.path(&w.file), w.vert, w.horiz)?;
    Ok(panel.image.is_some())
}

// At most one image mutation per presentation. An outstanding metadata query
// does not advance the script or accept a stale resource from a different client.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute(
    b: &Book,
    s: &mut State,
    a: &mut PreparedAudioChannels,
    view: &mut view::Display,
    h: &mut dyn HostServices,
    id: ClientId,
    budget: u32,
    mut elapsed: u32,
    skip: bool,
    reveal: bool,
) -> Result<bool> {
    for _ in 0..budget.min(2048) {
        let node = &b.nodes[&s.node];
        let Some(op) = node.ops.get(s.pc) else {
            if node.mode == 0
                && let Some(panel) = &mut s.link_window
                && !ready_panel(panel, b, view, h, id)?
            {
                return Ok(true);
            }
            s.branch(b)?;
            if s.mode != Mode::Read {
                break;
            }
            continue;
        };
        if let Op::Text(text) = op {
            let fast = skip || reveal;
            if !fast && s.remaining > elapsed {
                s.remaining -= elapsed;
                break;
            }
            elapsed = elapsed.saturating_sub(s.remaining);
            let ch = text[s.offset..]
                .chars()
                .next()
                .context("invalid text cursor")?;
            if !view.push(h, s, b, ch)? {
                break;
            }
            s.offset += ch.len_utf8();
            s.remaining = if fast { 0 } else { b.speed };
            if s.offset == text.len() {
                s.pc += 1;
                s.offset = 0
            }
            continue;
        }
        let mut changed = false;
        match op {
            Op::Text(_) => unreachable!(),
            Op::Advance => {
                if !skip {
                    s.mode = Mode::Click
                }
            }
            Op::Line => s.line(b),
            Op::Page => s.page(),
            Op::Wait(ms) => {
                if !skip && *ms > 0 {
                    s.mode = Mode::Delay;
                    s.remaining = *ms
                }
            }
            Op::Serif(x) => s.font.serif = *x,
            Op::Color(c) => s.font.color = *c,
            Op::Size(n) => s.font.size = *n,
            Op::DefaultFont => s.font = b.font,
            Op::Graph(..) | Op::Fill(..) => {
                match op {
                    Op::Graph(file, _) => {
                        s.bg = file.clone();
                        s.fills.clear();
                    }
                    Op::Fill(color, _) => {
                        if color[3] == 255 {
                            s.bg.clear();
                            s.fills.clear()
                        }
                        ensure!(s.fills.len() < 64, "too many translucent fills");
                        s.fills.push(*color)
                    }
                    _ => unreachable!(),
                }
                changed = true;
            }
            Op::Window(name) => {
                let mut next = name
                    .as_deref()
                    .map(|k| state::Panel::new(b, k))
                    .transpose()?;
                if let Some(panel) = &mut next
                    && !ready_panel(panel, b, view, h, id)?
                {
                    return Ok(true);
                }
                s.window = next;
                changed = true;
            }
            Op::LinkWindow(name) => {
                // Selecting the definition has no visible effect until a menu link.
                s.link_window = name
                    .as_deref()
                    .map(|k| state::Panel::new(b, k))
                    .transpose()?;
            }
            Op::Character(key, file, vert, horiz) => {
                let Some(rect) = image_rect(view, h, id, b.path(file), *vert, *horiz)? else {
                    return Ok(true);
                };
                let sprite = state::Character {
                    key: key.clone(),
                    file: file.clone(),
                    rect,
                };
                if let Some(old) = s.sprites.iter_mut().find(|p| p.key == *key) {
                    *old = sprite
                } else {
                    ensure!(s.sprites.len() < 64, "character limit");
                    s.sprites.push(sprite)
                }
                changed = true;
            }
            Op::Delete(key) => {
                s.sprites.retain(|p| p.key != *key);
                changed = true
            }
            Op::Clear => {
                s.sprites.clear();
                changed = true
            }
            Op::Music(ch, file, fade) => {
                play(h, a, *ch, b.path(file), *fade)?;
                if *ch != 1 {
                    s.tracks.insert(ch.to_string(), file.clone());
                }
            }
            Op::Stop(ch, fade) => {
                a.stop(h, *ch, *fade as f32)?;
                s.tracks.remove(&ch.to_string());
            }
            Op::Disc(track) => bail!("CD audio track {track} requires a disc audio provider"),
            Op::Counter(name, add, n, t) => {
                if s.change(b, name, *add, *n, *t)? {
                    persistent(&*h.storage(id)?, b, s)?
                }
            }
        }
        s.pc += 1;
        // WorkFile v7 sub_47D014 and v8 sub_486BC0 start a new text page
        // on every completed picture or character mutation, including cuts.
        if changed {
            s.page();
            // Both dispatchers also request the project transition for Char*.
            let mut fade = match op {
                Op::Graph(_, Some(f)) | Op::Fill(_, Some(f)) => f,
                Op::Graph(..) | Op::Fill(..) => &b.background_fade,
                _ => &b.character_fade,
            }
            .clone();
            if fade.ms == u32::MAX {
                fade.ms = b.background_ms;
            }
            if fade.kind == "DEFAULT" {
                fade.kind.clone_from(&b.background_fade.kind);
            }
            if fade.ms > 0 && !skip && !matches!(fade.kind.as_str(), "NONE" | "") {
                // v8 47660E draws the destination at 100%, but releases
                // the script only when the integral percentage exceeds 100.
                s.remaining = if b.version >= 8 && fade.mask().is_some() {
                    fade.ms.saturating_add(fade.ms.div_ceil(100))
                } else {
                    fade.ms
                };
                s.mode = Mode::Delay;
                view.transition = Some(fade);
            }
        }
        if s.mode != Mode::Read || changed {
            break;
        }
    }
    Ok(false)
}
