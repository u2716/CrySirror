// SPDX-License-Identifier: MPL-2.0
//! Questions of the program, drawn by the engine.
use anyhow::Result;
use crysirror_core::{
    service::{EngineQuery, HostServices},
    state::ClientId,
};
use serde_json::{Value as Json, json};

const ID: u32 = 1;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Question {
    Quit,
    Title,
    Version,
}

impl Question {
    fn text(self) -> &'static str {
        match self {
            Self::Quit => "ゲームを終了します\n\nよろしいですか？",
            Self::Title => "タイトルへ戻ります\n\n戻ってもよろしいですか？",
            Self::Version => "Clover Heart's\n\nversion 1.00",
        }
    }
    pub fn open(self) -> Json {
        let buttons = match self {
            Self::Version => json!([{"id": 2, "label": "OK"}]),
            _ => json!([{"id": 1, "label": "はい"}, {"id": 2, "label": "いいえ"}]),
        };
        let default = if self == Self::Version { 2 } else { 1 };
        json!({"op": "open_dialog", "dialog": {
            "id": ID, "title": "", "message": self.text(),
            "buttons": buttons, "default": default, "cancel": 2, "font": "default", "text_size": 18,
        }})
    }
    /// The answer, once there is one.
    pub fn poll(self, h: &mut dyn HostServices, client: ClientId) -> Result<Option<bool>> {
        let events: Vec<Json> = serde_json::from_slice(&h.query_engine(client, EngineQuery::DialogEvents)?)?;
        let answer = events.iter().find(|event| event["kind"] == "dialog_result" && event["widget"]["id"] == ID);
        Ok(answer.map(|event| event["value"] == 1))
    }
}
