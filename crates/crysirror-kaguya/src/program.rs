// SPDX-License-Identifier: MPL-2.0
//! Start 4D1D70, selector byte flags followed by a WORD. The named
//! registers come from 46ED90. UI screens use the portable stage.
use super::*;
use crysirror_core::service::{MediaPhase, MediaRequest};

pub(super) struct Selection {
    labels: Vec<String>,
    results: Vec<i32>,
    focus: usize,
    selector: i32,
}
impl Selection {
    fn new(selector: i32, entries: Vec<(String, i32)>) -> Result<Self> {
        ensure!(
            !entries.is_empty() && entries.len() <= 12,
            "invalid program menu"
        );
        let (labels, results) = entries.into_iter().unzip();
        Ok(Self {
            labels,
            results,
            focus: 0,
            selector,
        })
    }
}
// ItemTradeDialog 510C50 / 5111C0, pairs of register and price at 57B148.
const PRICES: [i32; 8] = [1, 2, 3, 5, 3, 2, 5, 4];
impl modern::State {
    fn buy(&mut self, i: usize) -> Result<()> {
        let price = *PRICES.get(i).context("item index")?;
        let key = 57 + i as i32;
        let balance = self.get(41);
        ensure!(self.get(key) == 0 && balance >= price, "item unavailable");
        self.values.insert(key, 1);
        self.values.insert(41, balance - price);
        self.values.insert(56, self.get(56).wrapping_add(price));
        Ok(())
    }
}
impl Player {
    fn program_menu(&mut self, selector: i32, entries: Vec<(String, i32)>) -> Result<()> {
        let list = Selection::new(selector, entries)?;
        self.stage.menu(&list.labels, 0)?;
        self.wait = Wait::Program(list);
        Ok(())
    }
    fn exchange(&mut self) -> Result<()> {
        let mut entries = vec![];
        let balance = self.modern.get(41);
        for (i, price) in PRICES.into_iter().enumerate() {
            if self.modern.get(57 + i as i32) != 0 || price > balance {
                continue;
            }
            let name = self
                .modern
                .item_names
                .get(i)
                .cloned()
                .unwrap_or_else(|| format!("{}", i + 1));
            entries.push((format!("{name}  {price} / {balance}"), i as i32));
        }
        entries.push(("戻る".into(), -1));
        self.program_menu(20, entries)
    }
    pub(super) fn program(&mut self, h: &mut dyn HostServices, op: i32) -> Result<bool> {
        let p = self.modern.get(13);
        let q = self.modern.get(14);
        let result = self.modern.get(12);
        match op {
            0 if self.modern.get(5) != 0 => return Ok(false),
            0 => {
                // 473C80 fetches the ending string from the same message
                // groups used by text_string. A movie uses the file table.
                let text = self.modern.messages.get(p)?;
                let [w, height] = self.config.canvas.context("missing canvas")?;
                self.stage.clear(-2)?;
                self.stage.visible(-2, true)?;
                self.stage.overlay_text(w / 12, height / 8, &text)?;
                self.audio.stop(h, 0, 0.)?;
                self.modern.music = None;
                self.wait = Wait::Dialogue;
                return Ok(true);
            }
            8 => {
                let name = self
                    .modern
                    .files
                    .get(usize::try_from(p)?)
                    .context("movie index")?;
                let path = VfsPath::new(Mount::Asset, name)?;
                let asset = h.media_request(
                    self.id,
                    MediaRequest::Play {
                        id: 1,
                        asset: path.relative().into(),
                        looping: false,
                        audio: true,
                        gain: 1.0,
                    },
                )?;
                self.stage.movie = Some(asset.relative().into());
                self.stage.dirty = true;
                self.wait = Wait::Movie;
                return Ok(true);
            }
            1 => {
                self.profile.persistent[0] = 1;
                self.persist(h)?;
            }
            2 => {
                // 502CA0 / 504310 report the selected entry in prog_result.
                // Use the SCR route variables when no native map skin exists.
                let mut entries = vec![];
                for i in 0..9 {
                    let pos = self.modern.get(74 + i);
                    if pos <= 0 {
                        continue;
                    }
                    let name = self
                        .modern
                        .route_names
                        .get(i as usize)
                        .cloned()
                        .unwrap_or_else(|| format!("{}", i + 1));
                    entries.push((format!("{pos}  {name}"), i));
                }
                entries.push(("戻る".into(), -1));
                self.program_menu(op, entries)?;
                return Ok(true);
            }
            3 => {
                self.stage.date = Some(format!(
                    "{}/{}  {}",
                    self.modern.get(27),
                    self.modern.get(28),
                    self.modern.get(30)
                ));
                self.stage.dirty = true;
                return Ok(true);
            }
            4 | 5 => {
                self.stage.visible(-2, op == 4)?;
                self.stage.hud_visible = op == 4;
                return Ok(true);
            }
            14 => {
                // 50EB70 uses two alternatives per event, three cost levels.
                ensure!(
                    (0..3).contains(&p) && (0..3).contains(&q),
                    "invalid character selection {p}/{q}"
                );
                let mut entries = vec![];
                for i in 0..2 {
                    let price = q + i + 1;
                    if self.modern.get(41) < price {
                        continue;
                    }
                    let name = self
                        .modern
                        .route_names
                        .get(p as usize)
                        .cloned()
                        .unwrap_or_else(|| format!("{}", p + 1));
                    entries.push((format!("{}  {}  ({})", name, i + 1, price), i))
                }
                entries.push(("戻る".into(), -1));
                self.program_menu(op, entries)?;
                return Ok(true);
            }
            6 | 15 => {} // 6 jumps to the epilogue, 15 calls nullsub_1.
            7 => {
                self.seed = self.seed.wrapping_mul(214013).wrapping_add(2531011);
                self.modern.values.insert(
                    12,
                    ((self.seed >> 16) & 32767) as i32 % if result == 0 { 1 } else { result },
                );
            }
            9 => self.modern.skip_mode = true,
            10 => {
                self.modern
                    .values
                    .insert(12, i32::from(self.modern.auto_mode));
            }
            11 => {
                let text = self.modern.messages.get(self.modern.get(16))?;
                let x = if self.modern.get(20) != 0 {
                    let [w, _] = self.config.canvas.context("missing canvas")?;
                    (w - 20 * text.chars().count() as i32) / 2
                } else {
                    self.modern.get(18)
                };
                self.stage.overlay_text(x, self.modern.get(19), &text)?;
                self.wait = Wait::Dialogue;
                return Ok(true);
            }
            12 | 13 => {
                let slot = self
                    .profile
                    .persistent
                    .get_mut(usize::try_from(p)?)
                    .context("program slot outside 0..32")?;
                if op == 12 {
                    self.modern.values.insert(12, (*slot).into());
                } else {
                    *slot = result as u16;
                    self.persist(h)?;
                }
            }
            16 | 17 => {
                let id = u16::try_from(p)?;
                if op == 17 {
                    self.modern
                        .values
                        .insert(12, self.profile.switches.contains(&id).into());
                } else {
                    if q != 0 {
                        self.profile.switches.insert(id);
                    } else {
                        self.profile.switches.remove(&id);
                    }
                    self.persist(h)?;
                }
            }
            18 | 21 => {
                let special = op == 21;
                let visible = self.modern.get(if special { 42 } else { 35 }) != 0;
                let point = self.modern.get(if special { 41 } else { 38 });
                let pos = if special {
                    [16, 54]
                } else {
                    [self.modern.get(36), self.modern.get(37)]
                };
                self.stage.gauges[usize::from(special)] = visible.then_some((pos, point));
                self.stage.dirty = true;
            }
            19 => {
                // 4C1F10 waits for a menu selection and writes menu_result.
                self.stage.visible(-2, true)?;
                self.wait = Wait::SceneChoice;
                return Ok(true);
            }
            20 => {
                self.exchange()?;
                return Ok(true);
            }
            22 => {
                self.stage.visible(-2, true)?;
                self.stage.hud_visible = true;
            }
            _ => bail!("invalid SCR program command {op}"),
        }
        Ok(false)
    }
    pub(super) fn program_input(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
    ) -> Result<bool> {
        let key = input.buttons_pressed;
        let cancel = key & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0;
        match &mut self.wait {
            Wait::Movie => {
                let phase = h.media_info(self.id, 1)?.phase;
                let stop =
                    cancel || key & (buttons::ENTER | buttons::MOUSE_LEFT | buttons::SPACE) != 0;
                if !stop && matches!(phase, MediaPhase::Loading | MediaPhase::Playing) {
                    return Ok(true);
                }
                h.media_request(self.id, MediaRequest::Remove { id: 1 })?;
                self.stage.movie = None;
                self.stage.dirty = true;
                ensure!(
                    !matches!(phase, MediaPhase::Failed),
                    "movie playback failed"
                );
            }
            Wait::Program(list) => {
                let n = list.labels.len();
                if key & buttons::DOWN != 0 {
                    list.focus = (list.focus + 1) % n
                }
                if key & buttons::UP != 0 {
                    list.focus = (list.focus + n - 1) % n
                }
                let hit = self.stage.choice_at(n, input.pointer_x, input.pointer_y)?;
                let click = key & buttons::MOUSE_LEFT != 0;
                if let Some(i) = hit
                    && (click || input.pointer_y != self.previous.pointer_y)
                {
                    list.focus = i;
                }
                self.previous = input;
                if !cancel
                    && key & (buttons::ENTER | buttons::SPACE) == 0
                    && !(click && hit.is_some())
                {
                    self.stage.menu(&list.labels, list.focus)?;
                    self.stage.publish(h, self.id)?;
                    return Ok(true);
                }
                let selected = if cancel { -1 } else { list.results[list.focus] };
                match list.selector {
                    20 if selected >= 0 => {
                        self.modern.buy(selected as usize)?;
                        self.exchange()?;
                        self.stage.publish(h, self.id)?;
                        return Ok(true);
                    }
                    20 => {}
                    14 => {
                        if selected >= 0 {
                            let cost = self.modern.get(14) + selected + 1;
                            self.modern.values.insert(41, self.modern.get(41) - cost);
                        }
                        self.modern.values.insert(12, selected);
                    }
                    _ => {
                        self.modern.values.insert(12, selected);
                    }
                }
                self.stage.clear(-2)?;
            }
            _ => bail!("invalid program wait"),
        }
        self.stage.publish(h, self.id)?;
        self.wait = Wait::Run;
        Ok(false)
    }
}
