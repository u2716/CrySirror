// SPDX-License-Identifier: MPL-2.0
//! Dialogs, popup menus and typed text on the shared interface.
use crate::{
    keys as key,
    compose, save,
    script::Value,
    text::label_width,
    vm::{Flow, Player, Step},
    wait::Wait,
};
use anyhow::Result;
use crysirror_core::{
    service::{
        EngineQuery, HostServices, TextInputSessionHandle, TextInputSessionSpec,
    },
    state::ClientId,
};
use serde_json::{Value as Json, json};

const DIALOG: u32 = 1;
const MENU: u32 = 2;
const BOX_LAYERS: u32 = 0x4000_0200;
const INPUT_LAYERS: u32 = 0x4000_0210;

pub(crate) fn ui(h: &mut dyn HostServices, client: ClientId, ops: Json) -> Result<()> {
    Ok(h.submit_engine(client, 1, &serde_json::to_vec(&json!({"ui": ops}))?)?)
}
pub(crate) fn set_title(h: &mut dyn HostServices, client: ClientId, title: &str) -> Result<()> {
    if title.is_empty() {
        return Ok(());
    }
    ui(h, client, json!([{"op": "set_title", "text": title}]))
}

/// Hides the text windows until the next input.
pub(crate) fn erase(p: &mut Player) -> Option<Wait> {
    let mut hidden = vec![];
    for id in p.settings.text_group.clone() {
        if let Some(layer) = p.stage.edit(id)
            && layer.visible
        {
            layer.visible = false;
            hidden.push(id);
        }
    }
    (!hidden.is_empty()).then_some(Wait::Erase(hidden))
}

/// What an accepted dialog does.
#[derive(Clone, Debug)]
pub(crate) enum Then {
    /// The script gets 1.
    Answer,
    Restart(Option<String>),
    Exit,
    Save(i32),
    Load(i32),
}

/// Opens a question. `kind` is the native 0 OK, 1 OK and Cancel, 2 Yes and No.
pub(crate) fn ask(
    p: &Player,
    h: &mut dyn HostServices,
    title: &str,
    message: &str,
    kind: i32,
    then: Then,
) -> Result<Wait> {
    let buttons = match kind {
        0 => json!([{"id": 1, "label": "OK"}]),
        1 => json!([{"id": 1, "label": "OK"}, {"id": 2, "label": "キャンセル"}]),
        _ => json!([{"id": 1, "label": "はい"}, {"id": 2, "label": "いいえ"}]),
    };
    let size = (p.stage.canvas[1] / 30).clamp(12, 64);
    let dialog = json!({
        "id": DIALOG, "title": title, "message": message, "buttons": buttons,
        "default": 1, "cancel": if kind == 0 { 1 } else { 2 },
        "font": p.face, "text_size": size,
    });
    ui(h, p.client, json!([{"op": "open_dialog", "dialog": dialog}]))?;
    Ok(Wait::Dialog(then))
}

fn events(h: &mut dyn HostServices, client: ClientId, query: EngineQuery) -> Result<Vec<Json>> {
    Ok(serde_json::from_slice(&h.query_engine(client, query)?)?)
}

pub(crate) fn poll_dialog(
    p: &mut Player,
    h: &mut dyn HostServices,
    then: &mut Then,
) -> Result<Step> {
    let result = events(h, p.client, EngineQuery::DialogEvents)?
        .into_iter()
        .find(|event| event["kind"] == "dialog_result" && event["widget"]["id"] == DIALOG)
        .and_then(|event| event["value"].as_f64());
    let Some(result) = result else {
        return Ok(Step::Pending);
    };
    // The click on the button is not the game's.
    p.input.pressed = 0;
    let accepted = result == 1.0;
    if let Then::Answer = then {
        return Ok(Step::Done(Some(Value::Num(accepted.into()))));
    }
    if !accepted {
        return Ok(Step::Done(None));
    }
    let flow = match then.clone() {
        Then::Answer => Flow::NONE,
        Then::Restart(script) => {
            p.restart(h, script.as_deref())?;
            return Ok(Step::Resumed);
        }
        Then::Exit => {
            p.frames.clear();
            save::write_system(p, h, true, true)?
        }
        Then::Save(slot) => save::save(p, h, slot, String::new())?,
        Then::Load(slot) => Flow::Wait(save::begin_load(p, slot)?),
    };
    Ok(match flow {
        Flow::Wait(wait) | Flow::Again(wait) => Step::Become(wait),
        Flow::Done(value) => Step::Done(value),
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PopupKind {
    Save,
    Load,
    Font,
}
pub(crate) struct Popup {
    kind: PopupKind,
    faces: Vec<String>,
    began: u64,
}

/// Slots in the popup menus.
const POPUP_SLOTS: i32 = 20;

pub(crate) fn popup(
    p: &Player,
    h: &mut dyn HostServices,
    kind: PopupKind,
    at: Option<[i32; 2]>,
) -> Result<Wait> {
    let mut faces = vec![];
    let item = |id: i32, label: String, enabled: bool, checked: bool| {
        json!({"id": id, "label": label, "enabled": enabled, "checked": checked})
    };
    let items: Vec<Json> = if kind == PopupKind::Font {
        faces = match h.font_library(p.client).and_then(|fonts| fonts.aliases()) {
            Ok(faces) => faces,
            Err(error) => {
                log::warn!("Yuka: no font list: {error}");
                vec!["default".into()]
            }
        };
        faces.truncate(64);
        faces
            .iter()
            .enumerate()
            .map(|(i, face)| item(i as i32 + 1, face.clone(), true, *face == p.face))
            .collect()
    } else {
        (1..=POPUP_SLOTS)
            .map(|slot| {
                let head = p.slots.heads.get(&slot);
                let label = head.map_or("----/--/-- --:--".to_owned(), |head| {
                    let time = crysirror_core::service::CivilTime::from_unix_ms(
                        p.client,
                        head.unix_ms,
                        head.utc_offset_seconds,
                    );
                    let date = time.map_or(String::new(), |time| {
                        save::date(
                            "%4.4d/%2.2d/%2.2d %2.2d:%2.2d",
                            &[1, 3, 4, 12, 13],
                            &time,
                        )
                    });
                    format!("{date} {}", head.index)
                });
                let label = format!("{slot:02}. {label}");
                item(slot, label, head.is_some() || kind == PopupKind::Save, false)
            })
            .collect()
    };
    let size = (p.stage.canvas[1] / 40).clamp(12, 48);
    let at = at.unwrap_or(p.input.at);
    ui(
        h,
        p.client,
        json!([
            {"op": "set_menu", "menu": {
                "id": MENU, "rect": [0, 0, 1, 1], "font": p.face, "text_size": size,
                "popup_width": size * 24, "row_height": size + size / 2,
                "visible": true, "context": true, "items": items,
            }},
            {"op": "open_menu", "id": MENU, "position": at},
        ]),
    )?;
    Ok(Wait::Popup(Popup {
        kind,
        faces,
        began: h.now_ms(),
    }))
}

pub(crate) fn poll_popup(
    p: &mut Player,
    h: &mut dyn HostServices,
    w: &mut Popup,
) -> Result<Step> {
    let chosen = events(h, p.client, EngineQuery::MenuEvents)?
        .into_iter()
        .find(|event| event["kind"] == "menu_activate" && event["menu_bar"] == MENU)
        .and_then(|event| event["widget"]["id"].as_i64());
    let Some(chosen) = chosen else {
        let open = h.query_engine(p.client, EngineQuery::ContextMenuOpen(MENU))?;
        if open == b"false" && h.now_ms() > w.began + 100 {
            p.input.pressed = 0;
            ui(h, p.client, json!([{"op": "remove_menu", "id": MENU}]))?;
            return Ok(Step::Done(None));
        }
        return Ok(Step::Pending);
    };
    p.input.pressed = 0;
    ui(h, p.client, json!([{"op": "remove_menu", "id": MENU}]))?;
    let slot = chosen as i32;
    Ok(match w.kind {
        PopupKind::Font => {
            if let Some(face) = w.faces.get(chosen as usize - 1) {
                p.face = face.clone();
                p.stage.dirty = true;
            }
            Step::Done(None)
        }
        PopupKind::Save => Step::Become(ask(
            p,
            h,
            "確認",
            "セーブします。よろしいですか？",
            2,
            Then::Save(slot),
        )?),
        PopupKind::Load => Step::Become(ask(
            p,
            h,
            "確認",
            "ロードします。よろしいですか？",
            2,
            Then::Load(slot),
        )?),
    })
}

/// A one line field the host's input method types into.
pub(crate) struct TextBox {
    pub rect: [i32; 4],
    pub text: String,
    height: i32,
    /// Longest text in CP932 bytes; zero has no limit.
    limit: usize,
    session: Option<TextInputSessionHandle>,
    first: u32,
    shown: String,
}
impl TextBox {
    pub fn new(rect: [i32; 4], height: i32, text: &str, limit: usize) -> Self {
        Self {
            rect,
            text: text.to_owned(),
            height: height.clamp(8, 128),
            limit,
            session: None,
            first: BOX_LAYERS,
            shown: String::new(),
        }
    }
    fn fits(&self, text: &str) -> bool {
        self.limit == 0 || encoding_rs::SHIFT_JIS.encode(text).0.len() <= self.limit
    }
    /// Takes what was typed since the last tick and draws the field again.
    fn poll(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        pressed: key::Bits,
        face: &str,
        canvas: [u32; 2],
    ) -> Result<()> {
        let [x, y, w, hgt] = self.rect;
        let session = match self.session {
            Some(session) => session,
            None => {
                let session = h.open_text_input_session(
                    client,
                    TextInputSessionSpec {
                        capture: true,
                        ime_allowed: true,
                        cursor_area: Some([x, y, w, hgt]),
                        ..Default::default()
                    },
                )?;
                *self.session.insert(session)
            }
        };
        let typed = h.take_text_input_committed(client, session)?;
        for c in typed.chars().filter(|c| !c.is_control()) {
            let longer = format!("{}{c}", self.text);
            if self.fits(&longer) {
                self.text = longer;
            }
        }
        if pressed & key::BACKSPACE != 0 {
            self.text.pop();
        }
        let info = h.text_input_session_info(client, session)?;
        let shown = format!("{}{}|", self.text, info.preedit);
        if shown == self.shown {
            return Ok(());
        }
        self.shown = shown;
        let order = [i32::MAX - 4, self.first as i32];
        let edge = json!({
            "id": self.first, "rect": [x - 1, y - 1, w + 2, hgt + 2], "order": order,
            "paint": {"kind": "solid", "color": [96, 96, 96, 255]},
        });
        let back = json!({
            "id": self.first + 1, "rect": [x, y, w, hgt], "order": [order[0], order[1] + 1],
            "paint": {"kind": "solid", "color": [255, 255, 255, 255]},
        });
        let text = json!({
            "id": self.first + 2, "rect": [x + 2, y + (hgt - self.height) / 2, canvas[0], canvas[1]],
            "order": [order[0], order[1] + 2], "viewport_clip": [x, y, w, hgt],
            "paint": {
                "kind": "text", "text": self.shown, "font": face, "size": self.height,
                "color": [0, 0, 0, 255],
            },
        });
        let puts = [edge, back, text].map(|layer| json!({"op": "put", "layer": layer}));
        compose::submit(h, client, &puts)
    }
    pub fn close(&mut self, h: &mut dyn HostServices, client: ClientId) -> Result<()> {
        if let Some(session) = self.session.take() {
            h.release_text_input_session(client, session)?;
            let remove = [0, 1, 2].map(|i| json!({"op": "remove", "id": self.first + i}));
            compose::submit(h, client, &remove)?;
        }
        Ok(())
    }
}

impl Player {
    pub fn poll_text_box(&mut self, h: &mut dyn HostServices) -> Result<()> {
        // A modal dialog has the keyboard while it is open.
        if matches!(self.waits.last(), Some(Wait::Input(_))) {
            return Ok(());
        }
        if let Some(field) = &mut self.text_box {
            let pressed = self.input.pressed;
            field.poll(h, self.client, pressed, &self.face, self.stage.canvas)?;
        }
        Ok(())
    }
}

/// `InputDialog`: a title, a field and two buttons.
pub(crate) struct InputBox {
    field: TextBox,
    title: String,
    buttons: [[i32; 4]; 2],
    drawn: bool,
}
pub(crate) fn input_box(p: &Player, title: &str, text: &str, limit: i32) -> Wait {
    let [w, h] = p.stage.canvas.map(|n| n as i32);
    let size = (h / 30).clamp(12, 64);
    let font = crate::settings::Font {
        height: size,
        ..Default::default()
    };
    let width = (label_width(&font, title) + size * 2).clamp(size * 18, w);
    let (left, top) = ((w - width) / 2, h / 2 - size * 4);
    let mut field = TextBox::new(
        [left + size, top + size * 3, width - size * 2, size * 3 / 2],
        size,
        text,
        limit.max(0) as usize,
    );
    field.first = INPUT_LAYERS + 8;
    let button = |i: i32| {
        [
            left + width / 2 + (i * 2 - 1) * size * 4 - size * 3,
            top + size * 11 / 2,
            size * 6,
            size * 3 / 2,
        ]
    };
    Wait::Input(Box::new(InputBox {
        field,
        title: title.to_owned(),
        buttons: [button(0), button(1)],
        drawn: false,
    }))
}

pub(crate) fn poll_input(
    p: &mut Player,
    h: &mut dyn HostServices,
    w: &mut InputBox,
) -> Result<Step> {
    if !w.drawn {
        w.drawn = true;
        let [x, y, width, _] = w.field.rect;
        let size = w.field.height;
        let mut layers = vec![json!({
            "rect": [x - size, y - size * 3, width + size * 2, size * 8],
            "paint": {"kind": "solid", "color": [236, 233, 216, 255]},
        })];
        let text = |text: &str, x: i32, y: i32| {
            json!({
                "rect": [x, y, p.stage.canvas[0], size * 2],
                "paint": {
                    "kind": "text", "text": text, "font": p.face, "size": size,
                    "color": [0, 0, 0, 255],
                },
            })
        };
        layers.push(text(&w.title, x, y - size * 2));
        for (rect, label) in w.buttons.iter().zip(["OK", "キャンセル"]) {
            layers.push(json!({
                "rect": rect, "paint": {"kind": "solid", "color": [192, 192, 192, 255]},
            }));
            layers.push(text(label, rect[0] + size / 2, rect[1] + size / 4));
        }
        let puts: Vec<Json> = layers
            .into_iter()
            .enumerate()
            .map(|(i, mut layer)| {
                layer["id"] = json!(INPUT_LAYERS + i as u32);
                layer["order"] = json!([i32::MAX - 4, INPUT_LAYERS + i as u32]);
                json!({"op": "put", "layer": layer})
            })
            .collect();
        compose::submit(h, p.client, &puts)?;
    }
    let pressed = p.input.pressed;
    let face = p.face.clone();
    w.field.poll(h, p.client, pressed, &face, p.stage.canvas)?;
    let clicked = |[x, y, width, height]: [i32; 4]| {
        pressed & key::MOUSE_LEFT != 0
            && (x..x + width).contains(&p.input.at[0])
            && (y..y + height).contains(&p.input.at[1])
    };
    let accept = clicked(w.buttons[0]) || pressed & key::ENTER != 0;
    if !accept && !clicked(w.buttons[1]) && pressed & key::ESCAPE == 0 {
        return Ok(Step::Pending);
    }
    if accept {
        p.typed = w.field.text.clone();
    }
    w.field.close(h, p.client)?;
    let remove: Vec<Json> = (0..6)
        .map(|i| json!({"op": "remove", "id": INPUT_LAYERS + i}))
        .collect();
    compose::submit(h, p.client, &remove)?;
    p.input.pressed = 0;
    Ok(Step::Done(Some(Value::Num(accept.into()))))
}
