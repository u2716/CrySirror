// SPDX-License-Identifier: MPL-2.0
//! Questions and settings of the program, put together from the shared
//! widgets of the engine.
use anyhow::Result;
use crysirror_core::{
    service::{EngineQuery, HostServices, InputFrame, buttons as b},
    state::ClientId,
};
use serde_json::{Value as Json, json};

const PANEL: u32 = 900;
const FIELD: u32 = PANEL + 1;
const BUTTONS: u32 = PANEL + 10;
const SWITCHES: u32 = PANEL + 20;
const ROWS: u32 = PANEL + 100;
const TEXT: i32 = 15;
const LINE: i32 = 22;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Panel {
    pub title: String,
    pub message: String,
    /// A list to choose from, and what is chosen.
    pub rows: Vec<String>,
    pub row: usize,
    pub switches: Vec<(String, bool)>,
    pub field: Option<String>,
    /// The first one is what Enter does and the last one what Escape does.
    pub buttons: Vec<String>,
}

fn columns(c: char) -> i32 {
    if c.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&c) { 1 } else { 2 }
}
/// Breaks a text after so many half-width columns.
fn wrap(text: &str, limit: i32) -> Vec<String> {
    let mut out = vec![];
    for line in text.lines() {
        let (mut own, mut used) = (String::new(), 0);
        for c in line.chars() {
            if used + columns(c) > limit {
                out.push(std::mem::take(&mut own));
                used = 0;
            }
            own.push(c);
            used += columns(c);
        }
        out.push(own);
    }
    out
}

impl Panel {
    pub fn message(title: &str, message: &str) -> Self {
        Self { title: title.into(), message: message.into(), buttons: vec!["OK".into()], ..Self::default() }
    }
    pub fn open(&self, canvas: [i32; 2]) -> Vec<Json> {
        let width = (canvas[0] - 12).clamp(120, 440);
        let inner = width - 24;
        let lines = wrap(&self.message, inner * 2 / (TEXT + 1));
        let button = ((inner + 8) / self.buttons.len().max(1) as i32 - 8).min(110);
        let row = if canvas[1] < 380 { 20 } else { 26 };
        let height = 40
            + lines.len() as i32 * LINE
            + self.rows.len() as i32 * row
            + self.switches.len() as i32 * 30
            + if self.field.is_some() { 38 } else { 0 }
            + 46;
        let place = [(canvas[0] - width) / 2, ((canvas[1] - height) / 2).max(0), width, height];
        let mut out = vec![json!({
            "id": PANEL, "rect": place, "kind": "panel", "z": 10000, "modal": true,
            "color": [236, 233, 216, 255],
        })];
        let mut put = |id: u32, kind: &str, rect: [i32; 4], text: &str, more: Json| {
            let mut widget = json!({
                "id": id, "parent": PANEL, "kind": kind, "rect": rect, "text": text, "font": "default",
                "text_size": TEXT, "text_color": [0, 0, 0, 255], "color": [236, 233, 216, 255],
            });
            if let Json::Object(more) = more {
                more.into_iter().for_each(|(name, value)| widget[name] = value);
            }
            out.push(widget);
        };
        put(PANEL + 2, "panel", [0, 0, width, 26], "", json!({"color": [10, 36, 106, 255]}));
        put(PANEL + 3, "label", [0, 0, width, 26], &self.title, json!({"text_color": [255, 255, 255, 255]}));
        let mut y = 34;
        for (i, line) in lines.iter().enumerate() {
            put(PANEL + 40 + i.min(50) as u32, "label", [12, y, inner, LINE], line, Json::Null);
            y += LINE;
        }
        if let Some(text) = &self.field {
            let white = json!({"color": [255, 255, 255, 255], "max_length": 255});
            put(FIELD, "text_field", [12, y + 4, inner, 28], text, white);
            y += 38;
        }
        for (i, text) in self.rows.iter().enumerate() {
            let colours = if i == self.row {
                json!({"color": [10, 36, 106, 255], "text_color": [255, 255, 255, 255]})
            } else {
                json!({"color": [255, 255, 255, 255]})
            };
            put(ROWS + i as u32, "button", [12, y, inner, row], text, colours);
            y += row;
        }
        for (i, (text, on)) in self.switches.iter().enumerate() {
            let value = json!({"value": if *on { 1.0 } else { 0.0 }});
            put(SWITCHES + i as u32, "toggle", [12, y + 2, inner, 26], text, value);
            y += 30;
        }
        let all = self.buttons.len() as i32 * (button + 8) - 8;
        for (i, text) in self.buttons.iter().enumerate() {
            let x = (width - all) / 2 + i as i32 * (button + 8);
            let wide = text.chars().map(columns).sum::<i32>() * TEXT / 2;
            let look = json!({"color": [212, 208, 200, 255], "text_inset": [((button - wide) / 2 - 6).max(2), 5]});
            put(BUTTONS + i as u32, "button", [x, y + 8, button, 28], text, look);
        }
        let mut out: Vec<Json> = out.into_iter().map(|widget| json!({"op": "put", "widget": widget})).collect();
        out.push(json!({"op": "focus", "id": if self.field.is_some() { FIELD } else { BUTTONS }}));
        out
    }
    /// Follows what the user does. Gives the number of the button in the end.
    pub fn poll(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        input: &InputFrame,
        canvas: [i32; 2],
        ui: &mut Vec<Json>,
    ) -> Result<Option<usize>> {
        let events: Vec<Json> = serde_json::from_slice(&h.query_engine(client, EngineQuery::UiEvents)?)?;
        let mut chosen = (input.buttons_pressed & b::ESCAPE != 0).then(|| self.buttons.len().saturating_sub(1));
        for event in events {
            let Some(id) = event["widget"]["id"].as_u64().map(|id| id as u32) else { continue };
            let kind = event["kind"].as_str().unwrap_or_default();
            match (id, kind) {
                (FIELD, "submit") => chosen = Some(0),
                (BUTTONS..SWITCHES, "activate") => chosen = Some((id - BUTTONS) as usize),
                (SWITCHES..ROWS, "change") => {
                    if let Some((_, on)) = self.switches.get_mut((id - SWITCHES) as usize) {
                        *on = event["value"].as_f64().is_some_and(|value| value > 0.5);
                    }
                }
                (ROWS.., "activate") if ((id - ROWS) as usize) < self.rows.len() => {
                    self.row = (id - ROWS) as usize;
                    ui.push(json!({"op": "remove", "id": PANEL}));
                    ui.extend(self.open(canvas));
                }
                _ => {}
            }
        }
        if chosen.is_some() {
            if let Some(field) = &mut self.field {
                let widget: Json = serde_json::from_slice(&h.query_engine(client, EngineQuery::UiWidget(FIELD))?)?;
                if let Some(text) = widget["text"].as_str().or_else(|| widget["spec"]["text"].as_str()) {
                    *field = text.to_owned();
                }
            }
            ui.push(json!({"op": "remove", "id": PANEL}));
        }
        Ok(chosen)
    }
}

/// An entry of the menu that the right button opens.
pub type Entry = (u32, &'static str, bool);
const MENU: u32 = 3;

pub fn open_menu(entries: &[Entry], at: [i32; 2]) -> Vec<Json> {
    let items: Vec<Json> =
        entries.iter().map(|(id, label, enabled)| json!({"id": id, "label": label, "enabled": enabled})).collect();
    let menu = json!({
        "id": MENU, "rect": [0, 0, 160, 24], "font": "default", "text_size": 15, "popup_width": 220,
        "row_height": 24, "context": true, "items": items,
    });
    vec![json!({"op": "set_menu", "menu": menu}), json!({"op": "open_menu", "id": MENU, "position": at})]
}
pub fn poll_menu(h: &mut dyn HostServices, client: ClientId) -> Result<Option<u32>> {
    let events: Vec<Json> = serde_json::from_slice(&h.query_engine(client, EngineQuery::MenuEvents)?)?;
    let chosen = events.iter().find(|event| event["kind"] == "menu_activate" && event["menu_bar"] == MENU);
    Ok(chosen.and_then(|event| event["widget"]["id"].as_u64()).map(|id| id as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_messages_are_wrapped() {
        assert_eq!(wrap("ああああab\nc", 4), ["ああ", "ああ", "ab", "c"]);
        let panel = Panel { rows: vec!["一".into(); 10], ..Panel::message("題", "文") };
        let widgets = panel.open([308, 340]);
        let place = &widgets[0]["widget"]["rect"];
        assert!(place[1].as_i64().unwrap() + place[3].as_i64().unwrap() <= 340);
    }
}
