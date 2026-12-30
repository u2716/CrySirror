// SPDX-License-Identifier: MPL-2.0
//! Text, pages, waits for the reader, selections and script control.
use super::{Answer, Args, Site};
use crate::{
    entry, history,
    keywait::{KeyWait, Timing},
    save,
    script::Value,
    select::{CASES, SelectWait},
    vm::{Flow, Player},
    wait::{TextWait, Wait, key},
};
use anyhow::{Context, Result};
use crysirror_core::service::HostServices;

const NONE: Answer = Ok(Some(Flow::NONE));

impl Player {
    /// The layer a text without a layer number goes to, and the texts.
    fn lines(&self, a: Args, window: i32) -> Vec<(i32, Vec<char>)> {
        if a.len() == 1 {
            return vec![(window, a.s(0).chars().collect())];
        }
        (0..a.len() / 2)
            .map(|i| (a.n(i * 2), a.s(i * 2 + 1).chars().collect()))
            .collect()
    }

    pub(super) fn story(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        a: Args,
        site: Site,
    ) -> Answer {
        let at = site.pc;
        match op {
            "StrOut" | "StrOutNW" | "StrOutNWC" | "NameOut" => {
                let window = if op == "NameOut" {
                    self.name_window
                } else {
                    self.text_window
                };
                let lines = self.lines(a, window);
                if matches!(op, "StrOutNWC" | "NameOut") {
                    for (id, text) in &lines {
                        let font = self.stage.layer(*id).map_or(0, |layer| layer.font);
                        let font = self.settings.font(font);
                        if let Some(layer) = self.stage.edit(*id) {
                            let [left, _, right, _] = layer.pen.rect;
                            let width = crate::text::width(&font, text);
                            layer.pen.at[0] = left + (right - left - width) / 2;
                            layer.pen.last = layer.pen.at;
                        }
                    }
                }
                let speed = if op == "StrOut" {
                    self.settings.text_speed
                } else {
                    0
                };
                return wait(Wait::Text(TextWait {
                    at,
                    lines,
                    speed,
                    next: 0,
                    turned: None,
                }));
            }
            "LF" => {
                let ids = if a.len() == 0 {
                    vec![self.text_window]
                } else {
                    a.list(0)
                };
                self.setter(0, |setter, stage| {
                    for id in ids {
                        if let Some(layer) = stage.edit(id) {
                            setter.break_line(layer);
                        }
                    }
                });
            }
            "PF" => {
                let ids = a.list(0);
                self.turn_page((!ids.is_empty()).then_some(&ids));
            }
            "KeyWait" => return wait(key(at, Timing::None)),
            "KeyWaitTTE" => return wait(key(at, Timing::Elapsed)),
            "KeyWaitTTELoop" => return wait(key(at, Timing::Looped)),
            "KeyWaitNA" => {
                if !self.reading {
                    return wait(key(at, Timing::None));
                }
            }
            "KeyVoiceWait" => {
                let mut wait = KeyWait::new(at);
                wait.voice = true;
                return Ok(Some(Flow::Wait(Wait::Key(Box::new(wait)))));
            }
            "HistoryMode" => return wait(Wait::History(history::open(self, false))),
            "HistoryRecord" => {
                let ids = a.list(0);
                self.history.record(&mut self.stage, &ids, false);
            }
            "HistoryReset" => self.history = Default::default(),
            "TextWindowInvisible" => {
                return Ok(Some(entry::erase(self).map_or(Flow::NONE, Flow::Wait)));
            }
            "GraphicFont" | "OriginalFont" => {
                let tinted = op == "OriginalFont";
                let sheet = if tinted {
                    self.settings.original_font.clone()
                } else {
                    self.settings.graphic_font.clone()
                };
                let window = self.text_window;
                let now = h.now_ms();
                self.setter(now, |setter, stage| {
                    setter.picture(stage, window, sheet.as_ref(), a.n(0), tinted);
                });
            }
            "Select" | "SelectTTE" | "SelectTTELoop" | "MouseSelect" | "MouseSelectL"
            | "MouseSelectTTE" | "MouseSelectTTELoop" => {
                let timing = if op.ends_with("Loop") {
                    Timing::Looped
                } else if op.ends_with("TTE") {
                    Timing::Elapsed
                } else {
                    Timing::None
                };
                let mouse = op.starts_with("Mouse");
                let left = op == "MouseSelectL";
                return wait(Wait::Select(SelectWait::new(at, mouse, a.0, timing, left)));
            }
            // Reached only after the case before it was chosen.
            op if CASES.contains(&op) => self.frame()?.skip_block(),
            "TTE" => {
                let limit = a.some(0).unwrap_or(i32::MAX);
                if self.elapsed != 0 && self.elapsed < limit {
                    self.elapsed = 0;
                } else {
                    self.frame()?.skip_block();
                }
            }
            "If" | "if" => {
                if a.0.first().is_none_or(|value| match value {
                    Value::Num(n) => *n == 0,
                    Value::Text(text) => text.is_empty(),
                }) {
                    let frame = self.frame()?;
                    frame.skip_block();
                    // The other branch runs instead of being jumped over.
                    if matches!(
                        frame.script.token(frame.pc),
                        Ok(crate::script::Token::Control(name, _)) if name == "else"
                    ) {
                        frame.pc += 1;
                    }
                }
            }
            "Random" => {
                let value = self.rand() as i32;
                let value = match a.len() {
                    0 => value,
                    1 => value % a.n(0).saturating_add(1).max(1),
                    _ => value % (a.n(1) - a.n(0) + 1).max(1) + a.n(0) + 1,
                };
                return Ok(Some(Flow::number(value)));
            }
            "ScriptCall" | "ScriptSubCall" => {
                let sub = op == "ScriptSubCall";
                if sub && self.in_story() {
                    let after = self.frame()?.pc;
                    self.autosave = Some(std::sync::Arc::new(save::Checkpoint::take(self, after)?));
                }
                // What the callee returns stays with the callee.
                self.frame()?.dest = None;
                let (name, label) = self.target(a, site)?;
                return self.push(&name, label.as_deref(), sub).map(Some);
            }
            "ScriptJump" => {
                if site.label {
                    let frame = self.frame()?;
                    let label = a.s(0);
                    frame.pc = *(frame.script.labels.get(&label))
                        .with_context(|| format!("no label {label}"))?;
                    return NONE;
                }
                let (name, label) = self.target(a, site)?;
                return self
                    .call_script(&name, label.as_deref(), false, true)
                    .map(Some);
            }
            "Return" => {
                let frame = self.frame()?;
                frame.pc = frame.script.code.len();
                return Ok(Some(Flow::Done(a.0.first().cloned())));
            }
            "Restart" => {
                let script = (a.len() >= 2).then(|| a.s(1));
                if a.n(0) != 0 {
                    self.restart(h, script.as_deref())?;
                    return NONE;
                }
                return wait(entry::ask(
                    self,
                    h,
                    "確認",
                    "タイトルへ戻りますか？",
                    2,
                    entry::Then::Restart(script),
                )?);
            }
            "ScriptExit" => {
                if a.n(0) != 0 || self.settings.exit_silent {
                    let flow = save::write_system(self, h, true, true)?;
                    self.frames.clear();
                    return Ok(Some(flow));
                }
                return wait(entry::ask(
                    self,
                    h,
                    "確認",
                    "終了します。よろしいですか？",
                    2,
                    entry::Then::Exit,
                )?);
            }
            "SelectID" => {
                let frame = self.frame()?;
                if let Some(id) = a.some(0) {
                    frame.select_id = Some(id);
                }
                let id = frame.select_id.unwrap_or(-1);
                return Ok(Some(Flow::number(id)));
            }
            _ => return Ok(None),
        }
        NONE
    }

    /// The script and label of a call.
    fn target(&mut self, a: Args, site: Site) -> Result<(String, Option<String>)> {
        if site.label {
            return Ok((self.frame()?.name.clone(), Some(a.s(0))));
        }
        Ok((a.s(0), (a.len() >= 2).then(|| a.s(1))))
    }
}

fn wait(wait: Wait) -> Answer {
    Ok(Some(Flow::Wait(wait)))
}
