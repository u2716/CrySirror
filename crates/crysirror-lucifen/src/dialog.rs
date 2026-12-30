// SPDX-License-Identifier: MPL-2.0
//! Message boxes, drawn by the engine; scripts wait for the answer.
use anyhow::Result;
use crysirror_core::{
    service::{EngineQuery, HostServices},
    state::ClientId,
};
use serde_json::{Value as Json, json};

const ID: u32 = 1;

pub(crate) struct Dialog {
    client: ClientId,
}

impl Dialog {
    pub fn open(h: &mut dyn HostServices, client: ClientId, text: &str, asks: bool) -> Result<Self> {
        let buttons = if asks {
            json!([{"id": 1, "label": "はい"}, {"id": 2, "label": "いいえ"}])
        } else {
            json!([{"id": 1, "label": "OK"}])
        };
        let dialog = json!({
            "id": ID, "title": "", "message": text, "buttons": buttons,
            "default": 1, "cancel": if asks { 2 } else { 1 },
            "font": "default", "text_size": 20,
        });
        let batch = json!({"ui": [{"op": "open_dialog", "dialog": dialog}]});
        h.submit_engine(client, 1, &serde_json::to_vec(&batch)?)?;
        Ok(Self { client })
    }
    /// The answer, once there is one.
    pub fn poll(&mut self, h: &mut dyn HostServices) -> Result<Option<bool>> {
        let events: Vec<Json> =
            serde_json::from_slice(&h.query_engine(self.client, EngineQuery::DialogEvents)?)?;
        Ok(events
            .iter()
            .find(|event| event["kind"] == "dialog_result" && event["widget"]["id"] == ID)
            .and_then(|event| event["value"].as_f64())
            .map(|value| value == 1.0))
    }
}

const FRAME: u32 = 100;
const FIELD: u32 = FRAME + 2;
const OK: u32 = FRAME + 3;
const CANCEL: u32 = FRAME + 4;

/// A box in which the player types one line.
pub(crate) struct Prompt {
    client: ClientId,
    /// The last action of the field, by its serial number.
    last: u64,
}

/// What the player last did in the field: its serial number and its kind.
fn action(h: &mut dyn HostServices, client: ClientId) -> Result<(u64, String)> {
    let action: Json = serde_json::from_slice(&h.query_engine(client, EngineQuery::UiTextAction(FIELD))?)?;
    Ok((action["serial"].as_u64().unwrap_or(0), action["kind"].as_str().unwrap_or_default().to_owned()))
}

impl Prompt {
    /// `texts` are the title, the label and what the field shows at first.
    pub fn open(
        h: &mut dyn HostServices,
        client: ClientId,
        texts: [&str; 3],
        width: i32,
        at: [i32; 2],
        canvas: [u32; 2],
    ) -> Result<Self> {
        let [w, height] = [if width > 0 { width.max(200) } else { 320 }, 150];
        let [x, y] = if at[0] < 0 || at[1] < 0 {
            [(canvas[0] as i32 - w) / 2, (canvas[1] as i32 - height) / 2]
        } else {
            at
        };
        let put = |widget: Json| json!({"op": "put", "widget": widget});
        let label = |id: u32, y: i32, text: &str| {
            put(json!({"id": id, "parent": FRAME + 1, "kind": "label", "rect": [8, y, w - 16, 24],
                "font": "default", "text_size": 18, "text": text}))
        };
        let button = |id: u32, x: i32, text: &str| {
            put(json!({"id": id, "parent": FRAME + 1, "kind": "button", "rect": [x, 108, 90, 30],
                "font": "default", "text_size": 18, "text": text}))
        };
        let batch = json!({"ui": [
            put(json!({"id": FRAME, "rect": [0, 0, canvas[0], canvas[1]], "color": [0, 0, 0, 96],
                "z": 2_147_479_000, "modal": true, "keyboard_focusable": false})),
            put(json!({"id": FRAME + 1, "parent": FRAME, "rect": [x, y, w, height],
                "color": [48, 48, 56, 255], "keyboard_focusable": false})),
            label(FRAME + 5, 6, texts[0]),
            label(FRAME + 6, 34, texts[1]),
            put(json!({"id": FIELD, "parent": FRAME + 1, "kind": "text_field", "rect": [8, 64, w - 16, 32],
                "font": "default", "text_size": 18, "text": texts[2], "max_length": 254,
                "text_color": [0, 0, 0, 255], "color": [255, 255, 255, 255]})),
            button(OK, w / 2 - 94, "OK"),
            button(CANCEL, w / 2 + 4, "キャンセル"),
            {"op": "focus", "id": FIELD},
        ]});
        h.submit_engine(client, 1, &serde_json::to_vec(&batch)?)?;
        Ok(Self { client, last: action(h, client)?.0 })
    }

    /// The typed line, or that the player went back, once the box is closed.
    pub fn poll(&mut self, h: &mut dyn HostServices) -> Result<Option<Option<String>>> {
        // The box is modal, so only its field sees the keys.
        let (serial, kind) = action(h, self.client)?;
        let done = |wanted: &str| serial != self.last && kind == wanted;
        let (enter, escape) = (done("submit"), done("cancel"));
        let mut pressed = |id: u32| -> Result<bool> {
            let state: Json = serde_json::from_slice(&h.query_engine(self.client, EngineQuery::UiInteraction(id))?)?;
            Ok(state["activated"].as_bool().unwrap_or(false))
        };
        let answer = if escape || pressed(CANCEL)? {
            None
        } else if enter || pressed(OK)? {
            let field: Json = serde_json::from_slice(&h.query_engine(self.client, EngineQuery::UiWidget(FIELD))?)?;
            Some(field["text"].as_str().unwrap_or_default().to_owned())
        } else {
            return Ok(None);
        };
        let batch = json!({"ui": [{"op": "remove", "id": FRAME}]});
        h.submit_engine(self.client, 1, &serde_json::to_vec(&batch)?)?;
        Ok(Some(answer))
    }
}
