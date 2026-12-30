// SPDX-License-Identifier: MPL-2.0
//! The original draws these screens over its playfield. Keep the current
//! VM cursor and scene, and let the host handle modal focus and navigation.
use super::*;
use crysirror_core::service::EngineQuery;
use serde_json::Value;

const ROOT: u32 = 0x21000;
const BACK: u32 = ROOT + 1;
const SELECT: u32 = ROOT + 2;
const OLDER: u32 = ROOT + 12;
const NEWER: u32 = ROOT + 13;
const PAGE: u32 = 6;
const CHANNELS: [&str; 6] = [
    "Effects",
    "Voice",
    "Music",
    "Ambient A",
    "Ambient B",
    "Music B",
];

#[derive(Clone, Copy)]
pub(super) enum Screen {
    Slots { load: bool, dest: i32, first: usize },
    Mixer,
    History(usize),
}
fn put(h: &mut dyn HostServices, id: ClientId, ops: Vec<Value>) -> Result<()> {
    h.submit_engine(id, 1, &serde_json::to_vec(&json!({"ui":ops}))?)?;
    Ok(())
}

impl Player {
    pub(super) fn screen(&mut self, h: &mut dyn HostServices, screen: Screen) -> Result<()> {
        let [w, height] = self.config.canvas;
        ensure!(
            w >= 30 && height >= 18,
            "screen too small for Cyberworks menu"
        );
        let row = height / 9;
        let start = w / 10;
        let font = (height / 30).clamp(8, 36);
        let mut bindings =
            vec![json!({"buttons":buttons::MOUSE_RIGHT|buttons::ESCAPE,"event":"close"})];
        if matches!(screen, Screen::History(_) | Screen::Slots { .. }) {
            bindings.push(json!({"buttons":buttons::WHEEL_UP,"event":"older"}));
            bindings.push(json!({"buttons":buttons::WHEEL_DOWN,"event":"newer"}));
        }
        let mut ops = vec![
            json!({"op":"put","widget":{"id":ROOT,"kind":"panel","rect":[0,0,w,height],"modal":true,"key_event_scope":true,"key_events":bindings}}),
        ];
        let button = |id, x, y, width, text: &str| {
            json!({"op":"put","widget":{
            "id":id,"parent":ROOT,"kind":"button","rect":[x,y,width,row],
            "text":text,"font":"default","text_size":font,"activate_on_press":true}})
        };
        let mut focus = BACK;
        match screen {
            // 457410 / 44E070 mode 5 builds title-specific controls including
            // six gain sliders. Expose the six adapter channels directly.
            Screen::Slots { load, first, .. } => {
                let title = if load { "Load game" } else { "Save game" };
                ops.push(json!({"op":"put","widget":{"id":ROOT+20,"kind":"label","parent":ROOT,"rect":[start,0,8*start,row],"text":title,"font":"default","text_size":font}}));
                for i in 0..PAGE {
                    let (label, enabled) = self.slots.label(first + i as usize, load);
                    let mut op = button(SELECT + i, start, (i + 1) * row, 8 * start, &label);
                    op["widget"]["enabled"] = json!(enabled);
                    ops.push(op);
                    if focus == BACK && enabled {
                        focus = SELECT + i;
                    }
                }
                for (id, x, label, enabled) in [
                    (NEWER, start, "Previous", first > 0),
                    (OLDER, 4 * start, "Next", first + (PAGE as usize) < 50),
                ] {
                    let mut op = button(id, x, 7 * row, 2 * start, label);
                    op["widget"]["enabled"] = json!(enabled);
                    ops.push(op);
                }
            }
            Screen::Mixer => {
                for (i, label) in CHANNELS.iter().enumerate() {
                    let y = (1 + i as u32) * row;
                    ops.push(json!({"op":"put","widget":{"id":ROOT+20+i as u32,"kind":"label","parent":ROOT,"rect":[start,y,3*start,row],"text":label,"font":"default","text_size":font}}));
                    ops.push(json!({"op":"put","widget":{"id":SELECT+i as u32,"kind":"slider","parent":ROOT,
                        "rect":[4*start,y+row/4,5*start,row/2],"slider_keyboard":true,"value":self.gains[i]}}));
                }
                focus = SELECT;
            }
            // 45DE00 enters mode 6. 416990 sends wheel and drag movement
            // to the log. 454D20 replays the cue at the selected line.
            Screen::History(first) => {
                let count = self.message.history.len();
                for i in 0..PAGE {
                    if let Some((text, _)) = self.message.history.get(first + i as usize) {
                        ops.push(button(SELECT + i, start, row * (i + 1), 8 * start, text));
                        focus = SELECT;
                    } else if matches!(self.state, State::Screen(Screen::History(_))) {
                        // Moving to the last partial page must not leave older
                        // row widgets clickable.
                        ops.push(json!({"op":"put","widget":{"id":SELECT+i,"kind":"label","parent":ROOT,"rect":[start,row*(i+1),8*start,row],"text":"","font":"default"}}));
                    }
                }
                for (id, x, label, enabled) in [
                    (OLDER, start, "Older", first + 1 < count),
                    (NEWER, 4 * start, "Newer", first > 0),
                ] {
                    let mut op = button(id, x, 7 * row, 2 * start, label);
                    op["widget"]["enabled"] = json!(enabled);
                    ops.push(op);
                }
            }
        }
        ops.push(button(BACK, 7 * start, 7 * row, 2 * start, "Back"));
        ops.push(json!({"op":"focus","id":focus}));
        put(h, self.id, ops)?;
        self.state = State::Screen(screen);
        Ok(())
    }

    pub(super) fn poll_screen(&mut self, h: &mut dyn HostServices, screen: Screen) -> Result<()> {
        let events: Vec<Value> =
            serde_json::from_slice(&h.query_engine(self.id, EngineQuery::UiSubtreeEvents(ROOT))?)?;
        for e in events {
            let kind = e["kind"].as_str();
            let widget = u32::try_from(e["widget"]["id"].as_u64().context("missing UI owner")?)?;
            if kind == Some("close") || (kind == Some("activate") && widget == BACK) {
                put(h, self.id, vec![json!({"op":"remove","id":ROOT})])?;
                self.state = State::Running;
                break;
            }
            match screen {
                Screen::Slots { load, dest, first } => {
                    let next = match kind {
                        Some("activate") if (SELECT..SELECT + PAGE).contains(&widget) => {
                            let index = first + (widget - SELECT) as usize;
                            if self.slots.label(index, load).1 {
                                put(h, self.id, vec![json!({"op":"remove","id":ROOT})])?;
                                let index = self
                                    .slots
                                    .physical(index)
                                    .context("invalid save selection")?;
                                if self.config.profile == "2005" && !load {
                                    // 43C550 updates its result address after a successful write.
                                    self.slots.pending_result = Some(dest);
                                } else {
                                    self.vars.set(dest, 1)?;
                                }
                                if load {
                                    self.read_game(h, false, index)?
                                } else {
                                    self.save_game(h, false, index)?
                                }
                                break;
                            }
                            continue;
                        }
                        Some("older") | Some("activate")
                            if widget == OLDER || kind == Some("older") =>
                        {
                            first + PAGE as usize
                        }
                        Some("newer") | Some("activate")
                            if widget == NEWER || kind == Some("newer") =>
                        {
                            first.saturating_sub(PAGE as usize)
                        }
                        _ => continue,
                    };
                    if next != first && next < 50 {
                        self.screen(
                            h,
                            Screen::Slots {
                                load,
                                dest,
                                first: next,
                            },
                        )?;
                        break;
                    }
                }
                Screen::Mixer
                    if kind == Some("change") && (SELECT..SELECT + 6).contains(&widget) =>
                {
                    let value = e["value"]
                        .as_f64()
                        .context("invalid slider event")?
                        .clamp(0., 1.) as f32;
                    let channel = widget - SELECT;
                    self.channels.gain(h, channel, value, 0.)?;
                    self.gains[channel as usize] = value;
                }
                Screen::History(first) => {
                    let next = match kind {
                        Some("older") => first + 1,
                        Some("newer") => first.saturating_sub(1),
                        Some("activate") if widget == OLDER => first + PAGE as usize,
                        Some("activate") if widget == NEWER => first.saturating_sub(PAGE as usize),
                        Some("activate") if (SELECT..SELECT + PAGE).contains(&widget) => {
                            if let Some(&(_, cue)) =
                                self.message.history.get(first + (widget - SELECT) as usize)
                                && cue >= 0
                            {
                                self.sound(h, 1, cue, 0.)?;
                            }
                            continue;
                        }
                        _ => continue,
                    }
                    .min(self.message.history.len().saturating_sub(1));
                    if first != next {
                        self.screen(h, Screen::History(next))?;
                        break;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
