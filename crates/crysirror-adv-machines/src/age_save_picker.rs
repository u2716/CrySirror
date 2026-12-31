// SPDX-License-Identifier: MPL-2.0
//! AGERC host command 8, dialog 8 (10002270). The script controls the
//! developer gate. No indirect target is produced before an explicit choice.
use super::*;
use crysirror_core::service::{EngineQuery, HostServices};
use serde_json::{Value, json};

const ROOT: u32 = 0x4147500;
const PANEL: u32 = ROOT + 1;
const FIELD: u32 = ROOT + 2;
const PREV: u32 = ROOT + 3;
const NEXT: u32 = ROOT + 4;
const OK: u32 = ROOT + 5;
const CANCEL: u32 = ROOT + 6;
const ROW: u32 = ROOT + 16;

pub(crate) struct Picker {
    pub(crate) out: u32,
    canvas: [u32; 2],
    rows: usize,
    start: usize,
    edit: String,
    names: Vec<String>,
    last_action: u64,
}
fn matches(name: &str, suffix: &str, pattern: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() < 3 || &bytes[bytes.len() - 3..] != suffix.as_bytes() {
        return false;
    }
    if pattern.is_empty() {
        return true;
    }
    let mut text = name.chars();
    pattern
        .chars()
        .all(|p| text.next().is_some_and(|v| p == '?' || p == v))
        && text.next().is_none()
}
impl Catalog {
    fn entries(&self) -> impl Iterator<Item = (u32, &[u8])> {
        std::iter::once((0, self))
            .chain(self.appends.iter().map(|(&id, c)| (id, c)))
            .flat_map(|(sel, dir)| {
                dir.bytes[dir.records..]
                    .chunks_exact(80)
                    .take(dir.count as usize)
                    .enumerate()
                    .map(move |(index, r)| {
                        (
                            (sel << 24) | index as u32,
                            r[..64].split(|&v| v == 0).next().unwrap(),
                        )
                    })
            })
    }
    fn resolve_entry(&self, text: &str) -> Option<i32> {
        if text.is_empty() {
            return None;
        }
        let (raw, _, errors) = encoding_rs::SHIFT_JIS.encode(text);
        if errors {
            return None;
        }
        self.entries()
            .find(|(_, n)| **n == *raw)
            .map(|(id, _)| id as i32)
    }
}

enum Action {
    Submit,
    Cancel,
    Button(u32),
}
enum Update {
    Done(i32),
    Repaint,
    SetEdit,
    Wait,
}
impl Picker {
    pub(crate) fn new(
        dir: &Catalog,
        out: u32,
        name: &str,
        pattern: &str,
        initial: i32,
        canvas: [u32; 2],
    ) -> Result<Self> {
        // LABEL uses IAGEService +60/+64/+5c, not the script's T1/T2/T3
        // offset tables. No verified name table is mounted in this adapter.
        ensure!(
            name != "LABEL",
            "AGE 0x140 LABEL picker needs the original IAGEService label table (filter {pattern:?})"
        );
        ensure!(
            canvas[0] >= 320 && canvas[1] >= 200,
            "AGE picker canvas too small"
        );
        let rows = ((canvas[1].min(640) - 144) / 34).max(1) as usize;
        let mut names = Vec::new();
        let mut start = 0;
        for (id, bytes) in dir.entries() {
            if bytes.len() < 3 || &bytes[bytes.len() - 3..] != name.as_bytes() {
                continue;
            }
            let text = sjis(bytes)?;
            if matches(&text, name, pattern) {
                ensure!(names.len() < 65536, "AGE picker entry budget");
                if id == initial as u32 {
                    start = names.len() / rows * rows;
                }
                names.push(text);
            }
        }
        let edit = dir.member_name(initial as u32).unwrap_or_default();
        Ok(Self {
            out,
            rows,
            start,
            canvas,
            names,
            edit,
            last_action: 0,
        })
    }

    fn act(&mut self, dir: &Catalog, action: Action) -> Update {
        match action {
            Action::Cancel | Action::Button(CANCEL) => Update::Done(0),
            Action::Submit | Action::Button(OK) => dir
                .resolve_entry(&self.edit)
                .map_or(Update::Wait, Update::Done),
            Action::Button(PREV) if self.start > 0 => {
                self.start = self.start.saturating_sub(self.rows);
                Update::Repaint
            }
            Action::Button(NEXT) if self.start + self.rows < self.names.len() => {
                self.start += self.rows;
                Update::Repaint
            }
            Action::Button(id) if (ROW..ROW + self.rows as u32).contains(&id) => {
                if let Some(name) = self.names.get(self.start + (id - ROW) as usize) {
                    self.edit.clone_from(name);
                    Update::SetEdit
                } else {
                    Update::Wait
                }
            }
            _ => Update::Wait,
        }
    }
    fn draw(&self) -> Vec<Value> {
        let [cw, ch] = self.canvas;
        let w = cw.min(580);
        let h = self.rows as u32 * 34 + 134;
        let mut ops = vec![
            json!({"op":"put","widget":{"id":ROOT,"rect":[0,0,cw,ch],"color":[0,0,0,138],"z":2147479000,"modal":true,"keyboard_focusable":false}}),
            json!({"op":"put","widget":{"id":PANEL,"parent":ROOT,"rect":[(cw-w)/2,(ch-h)/2,w,h],"color":[38,39,46,255],"keyboard_focusable":false}}),
            json!({"op":"put","widget":{"id":ROOT+7,"parent":PANEL,"kind":"label","rect":[12,6,w-24,26],"font":"default","text_size":16,"text":format!("ファイル選択   {}/{}",self.start/self.rows+1,self.names.len().div_ceil(self.rows).max(1))}}),
            json!({"op":"put","widget":{"id":FIELD,"parent":PANEL,"kind":"text_field","rect":[12,36,w-24,32],"font":"default","text_size":17,"text":self.edit,"max_length":255,"text_color":[10,10,10,255],"color":[255,255,255,255]}}),
        ];
        let button = |id: u32, x: u32, y: u32, width: u32, text: &str| json!({"op":"put","widget":{"id":id,"parent":PANEL,"kind":"button","rect":[x,y,width,30],"font":"default","text_size":15,"text":text}});
        for (i, text) in self
            .names
            .iter()
            .skip(self.start)
            .take(self.rows)
            .enumerate()
        {
            ops.push(button(ROW + i as u32, 12, 78 + i as u32 * 34, w - 24, text));
        }
        if self.start > 0 {
            ops.push(button(PREV, 12, h - 42, 42, "前"));
        }
        if self.start + self.rows < self.names.len() {
            ops.push(button(NEXT, 60, h - 42, 42, "次"));
        }
        ops.push(button(OK, w - 202, h - 42, 72, "OK"));
        ops.push(button(CANCEL, w - 124, h - 42, 112, "キャンセル"));
        ops.push(json!({"op":"focus","id":FIELD}));
        ops
    }
    pub(crate) fn open(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        h.submit_engine(id, 1, &serde_json::to_vec(&json!({"ui":self.draw()}))?)?;
        let event: Value =
            serde_json::from_slice(&h.query_engine(id, EngineQuery::UiTextAction(FIELD))?)?;
        self.last_action = event["serial"].as_u64().unwrap_or_default();
        Ok(())
    }
    pub(crate) fn poll(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        dir: &Catalog,
    ) -> Result<Option<i32>> {
        let events: Vec<Value> =
            serde_json::from_slice(&h.query_engine(id, EngineQuery::UiSubtreeEvents(ROOT))?)?;
        let edit: Value =
            serde_json::from_slice(&h.query_engine(id, EngineQuery::UiTextAction(FIELD))?)?;
        let mut action = None;
        if let Some(serial) = edit["serial"].as_u64()
            && self.last_action != serial
        {
            self.last_action = serial;
            action = match edit["kind"].as_str() {
                Some("cancel") => Some(Action::Cancel),
                Some("submit") => Some(Action::Submit),
                _ => None,
            };
        }
        for event in events {
            if event["kind"] == "escape" {
                action = Some(Action::Cancel);
                break;
            }
            if event["kind"] == "activate"
                && let Some(widget) = event["widget"]["id"]
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
            {
                action = Some(Action::Button(widget));
                break;
            }
        }
        let Some(action) = action else {
            return Ok(None);
        };
        let widget: Value =
            serde_json::from_slice(&h.query_engine(id, EngineQuery::UiWidget(FIELD))?)?;
        self.edit = widget["text"]
            .as_str()
            .context("missing AGE picker edit field")?
            .to_owned();
        let close = json!({"op":"remove","id":ROOT});
        match self.act(dir, action) {
            Update::Wait => (),
            Update::SetEdit => h.submit_engine(
                id,
                1,
                &serde_json::to_vec(
                    &json!({"ui":[{"op":"set_text","id":FIELD,"text":self.edit,"font":"default"}]}),
                )?,
            )?,
            Update::Repaint => {
                h.submit_engine(id, 1, &serde_json::to_vec(&json!({"ui":[close]}))?)?;
                self.open(h, id)?;
            }
            Update::Done(value) => {
                h.submit_engine(id, 1, &serde_json::to_vec(&json!({"ui":[close]}))?)?;
                return Ok(Some(value));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(names: &[&str]) -> Catalog {
        let mut bytes = vec![0u8; 80 * names.len()];
        for (i, name) in names.iter().enumerate() {
            bytes[80 * i..80 * i + name.len()].copy_from_slice(name.as_bytes());
        }
        Catalog {
            save_header: vec![0; 0x12c],
            opened: Default::default(),
            appends: Default::default(),
            bytes,
            archives: 1,
            count: names.len() as u32,
            records: 0,
        }
    }
    #[test]
    fn age_picker_uses_catalog_ids_not_list_positions_or_seed() {
        let c = catalog(&[
            "SYSTEM4.BIN",
            "SC000.BIN",
            "SC0001.BIN",
            "SC0001.AGF",
            "SC9999.BIN",
        ]);
        let mut p = Picker::new(&c, 9, "BIN", "SC????.BIN", 4, [320, 200]).unwrap();
        assert_eq!(p.names, ["SC0001.BIN", "SC9999.BIN"]);
        assert_eq!(p.edit, "SC9999.BIN");
        let commands = p.draw();
        assert!(commands[0]["widget"]["modal"].as_bool().unwrap());
        assert_eq!(commands[3]["widget"]["text"], "SC9999.BIN");
        assert!(matches!(p.act(&c, Action::Button(PREV)), Update::Repaint));
        assert!(matches!(p.act(&c, Action::Button(ROW)), Update::SetEdit));
        assert_eq!(p.edit, "SC0001.BIN");
        assert!(matches!(p.act(&c, Action::Button(OK)), Update::Done(2)));
        p.edit = "INVALID".into();
        assert!(matches!(p.act(&c, Action::Submit), Update::Wait));
        assert!(matches!(p.act(&c, Action::Cancel), Update::Done(0)));
        assert!(matches!(p.act(&c, Action::Button(NEXT)), Update::Repaint));
        assert!(matches!(p.act(&c, Action::Button(ROW)), Update::SetEdit));
        assert!(matches!(p.act(&c, Action::Submit), Update::Done(4)));
    }
    #[test]
    fn age_picker_resolves_typed_append_names_and_never_guesses_label_pc() {
        let mut c = catalog(&["ROOT.BIN"]);
        c.appends
            .insert(3, catalog(&["$3$AUTORUN.BIN", "$3$SC0001.BIN"]));
        let mut p = Picker::new(&c, 3, "BIN", "SC????.BIN", 0, [800, 600]).unwrap();
        assert!(p.names.is_empty());
        p.edit = "$3$SC0001.BIN".into();
        assert!(matches!(p.act(&c, Action::Submit), Update::Done(0x3000001)));
        assert!(Picker::new(&c, 3, "LABEL", "J", 123, [800, 600]).is_err());
    }
}
