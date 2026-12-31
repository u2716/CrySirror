// SPDX-License-Identifier: MPL-2.0
//! AGE host callback 10 (0x144). The presenter owns IME composition. The
//! suspended script owns both string lvalues until acceptance or cancellation.
use super::*;
use crate::scene::{Layers, cell_width};
use crysirror_core::service::{
    HostServices, InputFrame, TextInputSessionHandle, TextInputSessionSpec, buttons as b,
};
use serde_json::json;

const LONG: &str = "字数オーバーです";
const HALF: &str = "半角文字は使用できません";
const UNENCODABLE: &str = "使用できない文字が含まれています";

#[derive(Clone, Copy, PartialEq)]
enum Rule {
    PjName(i32),
    Full,
    Deck,
    Split,
    Comment {
        wide: usize,
        narrow: usize,
        limit: usize,
        unicode: bool,
    },
}

impl Rule {
    // AGERC resource 10 is per title. 4422: 0x10002140, 4438: 0x6ff21760,
    // 4443: 0x6ff217c0, 3324 (たゆたう唄 SAVE): 0x100016d0.
    fn for_script(script: &Script, maximum: usize) -> Result<Self> {
        let comment = |wide, narrow, limit, unicode| Self::Comment {
            wide,
            narrow,
            limit,
            unicode,
        };
        Ok(match &script.bytes[..7] {
            b"SYS4422" => Self::Full,
            b"SYS4438" => Self::Deck,
            // 4.15D AGERC +2954 selects +2140. +2365 joins both fields,
            // +21C9 checks 60 bytes and +2229..+22D6 splits at a CP932
            // boundary with at most 30 bytes on either side.
            b"SYS3324" | b"SYS3335" | b"SYS4415" => Self::Split,
            b"SYS4443" | b"SYS4445" => comment(15, 8, 564, false),
            b"SYS4446" => comment(14, 7, 310, false),
            b"SYS4448" => comment(18, 9, 324, false),
            b"SYS4450" | b"SYS4472" | b"SYS4482" | b"SYS4485" => {
                comment(18, 9, 18 * maximum, false)
            }
            b"SYS5502" => comment(18, 9, 18 * maximum, true),
            _ => bail!(
                "unverified AGERC dialog 10 for {}",
                String::from_utf8_lossy(&script.bytes[..7])
            ),
        })
    }
    fn prompt(self) -> String {
        match self {
            Self::PjName(_) => "名前を入力してください",
            Self::Full => "文字入力（全角８文字以内）",
            Self::Deck => "デッキ名を入力してください。(最大全角12文字)",
            Self::Split => "コメントを入力してください。(最大全角30文字)",
            Self::Comment {
                wide: 18, limit, ..
            } => return format!("コメントを入力してください。(最大全角{}文字)", limit / 18),
            Self::Comment { .. } => "コメントを入力してください。",
        }
        .into()
    }
    fn validate(self, text: &str) -> std::result::Result<(&str, Option<&str>), &'static str> {
        // The wide DLL counts Unicode scalars, including a surrogate pair as
        // one. Earlier dialogs inspect actual CP932 bytes, not Unicode width.
        let mut used = 0;
        let mut single = false;
        let mut split = None;
        for (i, ch) in text.char_indices() {
            let bytes = if matches!(self, Self::Comment { unicode: true, .. }) {
                if ch.is_ascii() { 1 } else { 2 }
            } else {
                let mut buf = [0; 4];
                let (encoded, _, loss) = encoding_rs::SHIFT_JIS.encode(ch.encode_utf8(&mut buf));
                if loss {
                    return Err(if self == Self::Full {
                        HALF
                    } else {
                        UNENCODABLE
                    });
                }
                encoded.len()
            };
            match self {
                Self::PjName(_) => {
                    if used + bytes > 8 {
                        return Ok((&text[..i], None));
                    }
                    used += bytes;
                }
                Self::Comment {
                    wide,
                    narrow,
                    limit,
                    ..
                } => {
                    used += if bytes == 1 { narrow } else { wide };
                    if used > limit {
                        return Ok((&text[..i], None));
                    }
                }
                Self::Split => {
                    if used + bytes > 30 {
                        if split.is_some() {
                            return Err(LONG);
                        }
                        split = Some(i);
                        used = 0;
                    }
                    used += bytes;
                }
                Self::Full | Self::Deck => {
                    single |= bytes != 2;
                    used += bytes;
                    if used > if self == Self::Full { 16 } else { 24 } {
                        return Err(LONG);
                    }
                }
            }
        }
        if self == Self::Full && single {
            return Err(HALF);
        }
        if self == Self::Split {
            let (a, b) = text.split_at(split.unwrap_or(text.len()));
            return Ok((a, Some(b)));
        }
        Ok((text, None))
    }
}

pub(crate) struct Dialog {
    keys: [u32; 2],
    rule: Rule,
    input: String,
    cursor: usize,
    selected: bool,
    preedit: String,
    warning: Option<&'static str>,
    session: Option<TextInputSessionHandle>,
    base: Layers,
    canvas: [u32; 2],
    hover: Option<usize>,
}

impl Script {
    pub(super) fn edit_dialog(&self, s: &State, first: Arg, second: Arg) -> Result<Output> {
        let keys = [self.key(first, true)?, self.key(second, true)?];
        let rule = Rule::for_script(self, s.age.agerc.maximum.unwrap_or(18) as usize)?;
        let mut input = self.text(s, second)?;
        if rule == Rule::Split {
            input.insert_str(0, &self.text(s, first)?);
        }
        ensure!(input.len() <= 65536, "AGE editor initial string budget");
        Ok(Output::AgeEdit(Dialog {
            keys,
            rule,
            cursor: input.len(),
            selected: !input.is_empty(),
            input,
            preedit: String::new(),
            warning: None,
            session: None,
            base: Layers::new(),
            canvas: [0, 0],
            hover: None,
        }))
    }
}
type Rect = [i32; 4];
fn contains([x, y, w, h]: Rect, f: InputFrame) -> bool {
    (x..x + w).contains(&f.pointer_x) && (y..y + h).contains(&f.pointer_y)
}
impl Dialog {
    // PJADV 42aee0 invokes an empty single-line edit on an existing
    // text handle. Reuse the presenter and IME, never AGE string banks.
    pub(crate) fn pj_name(id: i32) -> Self {
        Self {
            rule: Rule::PjName(id),
            keys: [0; 2],
            input: String::new(),
            cursor: 0,
            selected: false,
            preedit: String::new(),
            warning: None,
            session: None,
            base: Layers::new(),
            canvas: [0, 0],
            hover: None,
        }
    }

    fn geometry(&self) -> [Rect; 4] {
        let [w, h] = self.canvas.map(|n| n as i32);
        let panel = (w - 24).clamp(240, 520);
        let x = (w - panel) / 2;
        let y = (h - 182) / 2;
        [
            [x, y, panel, 182],
            [x + 14, y + 45, panel - 28, 40],
            [x + panel - 212, y + 127, 88, 38],
            [x + panel - 114, y + 127, 100, 38],
        ]
    }
    fn size(&self) -> i32 {
        ((self.geometry()[1][2] - 12) / 20).clamp(12, 22)
    }
    fn shown_text(&self) -> (String, usize, i32) {
        let size = self.size();
        let max = self.geometry()[1][2] - 14;
        let mut start = self.cursor;
        let mut width = 0;
        for (i, c) in self.input[..self.cursor].char_indices().rev() {
            let next = width + cell_width(c, size);
            if next > max - size {
                break;
            }
            width = next;
            start = i;
        }
        let mut out = self.input[start..self.cursor].to_owned();
        let cursor = width;
        for c in self
            .preedit
            .chars()
            .chain(self.input[self.cursor..].chars())
        {
            width += cell_width(c, size);
            if width > max {
                break;
            }
            out.push(c);
        }
        (out, start, cursor)
    }
    fn spec(&self) -> TextInputSessionSpec {
        let [x, y, _, h] = self.geometry()[1];
        TextInputSessionSpec {
            capture: true,
            cursor_area: Some([x + 6 + self.shown_text().2, y + 5, 2, h - 10]),
            ..Default::default()
        }
    }
    fn layers(&self) -> Layers {
        let mut out = self.base.clone();
        let mut id = 0x7f00_0000u32;
        let mut put = |rect: Rect, paint: serde_json::Value| {
            while out.contains_key(&id) {
                id += 1;
            }
            out.insert(
                id,
                json!({"id":id,"order":[2147483646,id],"rect":rect,"paint":paint}),
            );
            id += 1;
        };
        let solid = |rgba: [u8; 4]| json!({"kind":"solid","color":rgba});
        let text = |s: &str, size: i32, rgba: [u8; 4]| json!({"kind":"text","font":"default","text":s,"size":size,"color":rgba});
        let white = [255; 4];
        let [panel, field, ok, cancel] = self.geometry();
        let [x, y, w, _] = panel;
        let [l, t, fw, fh] = field;
        put(
            [0, 0, self.canvas[0] as i32, self.canvas[1] as i32],
            solid([0, 0, 0, 132]),
        );
        put(panel, solid([33, 43, 60, 255]));
        put(
            [x + 14, y + 12, w - 28, 28],
            text(&self.rule.prompt(), ((w - 28) / 23).clamp(10, 18), white),
        );
        put(
            field,
            solid(if self.selected {
                [66, 105, 165, 255]
            } else {
                [246, 249, 255, 255]
            }),
        );
        let (visible, _, pen) = self.shown_text();
        let ink = if self.selected {
            white
        } else {
            [20, 32, 53, 255]
        };
        put(
            [l + 6, t + 6, fw - 12, fh - 8],
            text(&visible, self.size(), ink),
        );
        if !self.selected {
            put([l + 6 + pen, t + 5, 2, fh - 10], solid(ink));
        }
        if !self.preedit.is_empty() {
            let width = self
                .preedit
                .chars()
                .map(|c| cell_width(c, self.size()))
                .sum::<i32>();
            put(
                [l + 6 + pen, t + fh - 4, width.min(fw - 12 - pen).max(1), 2],
                solid([65, 152, 255, 255]),
            );
        }
        if let Some(warning) = self.warning {
            put(
                [x + 14, y + 92, w - 28, 27],
                text(warning, 16, [255, 175, 144, 255]),
            );
        }
        for (i, (rect, label)) in [(ok, "OK"), (cancel, "キャンセル")].into_iter().enumerate()
        {
            let [x, y, w, h] = rect;
            put(
                rect,
                solid(if self.hover == Some(i) {
                    [69, 127, 188, 255]
                } else {
                    [60, 77, 105, 255]
                }),
            );
            put(
                [x + if i == 0 { 32 } else { 10 }, y + 8, w - 8, h - 8],
                text(label, 16, white),
            );
        }
        out
    }

    pub(crate) fn open(
        &mut self,
        host: &mut dyn HostServices,
        id: ClientId,
        canvas: [u32; 2],
        shown: &Layers,
    ) -> Result<Layers> {
        self.base = shown.clone();
        self.canvas = canvas;
        self.session = Some(host.open_text_input_session(id, self.spec())?);
        Ok(self.layers())
    }
    pub(crate) fn close(&mut self, host: &mut dyn HostServices, id: ClientId) -> Result<()> {
        if let Some(handle) = self.session.take() {
            host.release_text_input_session(id, handle)?;
        }
        Ok(())
    }
    pub(crate) fn tick(
        &mut self,
        host: &mut dyn HostServices,
        id: ClientId,
        s: &mut State,
        f: InputFrame,
        keys: u64,
    ) -> Result<(Option<Layers>, bool)> {
        let session = self.session.context("missing AGE text input session")?;
        let info = host.text_input_session_info(id, session)?;
        if !info.focused {
            return Ok((None, false));
        }
        let committed = host.take_text_input_committed(id, session)?;
        match self.handle(s, f, keys, committed.as_str(), info.preedit.as_str())? {
            Step::Done => {
                self.close(host, id)?;
                Ok((Some(std::mem::take(&mut self.base)), true))
            }
            Step::Redraw => {
                let spec = self.spec();
                if info.spec.cursor_area != spec.cursor_area {
                    host.configure_text_input_session(id, session, spec)?;
                }
                Ok((Some(self.layers()), false))
            }
            Step::Idle => Ok((None, false)),
        }
    }
    fn handle(
        &mut self,
        s: &mut State,
        f: InputFrame,
        keys: u64,
        typed: &str,
        preedit: &str,
    ) -> Result<Step> {
        let [_, field, ok, cancel] = self.geometry();
        let hover = [ok, cancel].iter().position(|&r| contains(r, f));
        let click = keys & b::MOUSE_LEFT != 0;
        let mut dirty = self.hover != hover || self.preedit != preedit;
        self.hover = hover;
        let composing = !self.preedit.is_empty() || !preedit.is_empty();
        self.preedit.clear();
        self.preedit.push_str(preedit);
        if (click && hover == Some(1)) || (!composing && keys & b::ESCAPE != 0) {
            if let Rule::PjName(id) = self.rule {
                crate::pajamas::Settings::finish_name_input(s, id, None)?;
            }
            return Ok(Step::Done);
        }
        let typed = typed
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>();
        if !typed.is_empty() {
            let len = if self.selected { 0 } else { self.input.len() };
            if len + typed.len() > 65536 {
                self.warning = Some(LONG);
                return Ok(Step::Redraw);
            }
            self.clear_selection();
            self.input.insert_str(self.cursor, &typed);
            self.cursor += typed.len();
            self.warning = None;
            dirty = true;
        }
        if !composing && typed.is_empty() {
            let left = self.input[..self.cursor]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i);
            let right = self.cursor
                + self.input[self.cursor..]
                    .chars()
                    .next()
                    .map_or(0, char::len_utf8);
            if keys & b::ENTER != 0 || (click && hover == Some(0)) {
                let (a, b) = match self.rule.validate(&self.input) {
                    Ok(values) => values,
                    Err(message) => {
                        self.warning = Some(message);
                        return Ok(Step::Redraw);
                    }
                };
                if let Rule::PjName(id) = self.rule {
                    crate::pajamas::Settings::finish_name_input(s, id, Some(a))?;
                    return Ok(Step::Done);
                }
                let [first, second] = self.keys;
                let needed = usize::from(!s.strings.contains_key(&first))
                    + usize::from(
                        b.is_some() && second != first && !s.strings.contains_key(&second),
                    );
                ensure!(
                    s.strings.len() + needed <= 65536,
                    "AGE edit string capacity"
                );
                s.strings.insert(first, a.to_owned());
                if let Some(rest) = b {
                    s.strings.insert(second, rest.to_owned());
                }
                return Ok(Step::Done);
            } else if f.buttons_down & b::CTRL != 0 && keys & b::KEY_A != 0 {
                self.selected = true;
                self.cursor = self.input.len();
                dirty = true;
            } else if keys & (b::DELETE | b::BACKSPACE) != 0 {
                if !self.clear_selection() {
                    if keys & b::DELETE != 0 {
                        self.input.drain(self.cursor..right);
                    } else {
                        self.input.drain(left..self.cursor);
                        self.cursor = left;
                    }
                }
                self.warning = None;
                dirty = true;
            } else if keys & (b::HOME | b::END | b::LEFT | b::RIGHT) != 0 {
                self.cursor = if keys & b::HOME != 0 || self.selected && keys & b::LEFT != 0 {
                    0
                } else if keys & b::END != 0 || self.selected {
                    self.input.len()
                } else if keys & b::LEFT != 0 {
                    left
                } else {
                    right
                };
                self.selected = false;
                dirty = true;
            } else if click && contains(field, f) {
                let (_, start, _) = self.shown_text();
                let mut x = field[0] + 6;
                self.cursor = start;
                for c in self.input[start..].chars() {
                    let width = cell_width(c, self.size());
                    if f.pointer_x < x + width / 2 {
                        break;
                    }
                    x += width;
                    self.cursor += c.len_utf8();
                }
                self.selected = false;
                dirty = true;
            }
        }
        Ok(if dirty { Step::Redraw } else { Step::Idle })
    }
    fn clear_selection(&mut self) -> bool {
        if self.selected {
            self.selected = false;
            self.input.clear();
            self.cursor = 0;
            true
        } else {
            false
        }
    }
}
#[derive(PartialEq, Debug)]
enum Step {
    Idle,
    Redraw,
    Done,
}

#[cfg(test)]
#[path = "age_edit_tests.rs"]
mod tests;

#[path = "age_field.rs"]
mod field;

// These are native AGE service bindings only. No DLL bytes or host function
// pointers enter the VM. The menu's static setting outlives module reloads.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Exports {
    loaded: bool,
    length_slots: std::collections::BTreeSet<u32>,
    #[serde(default)]
    field: Box<field::Field>,
    maximum: Option<u16>,
}
impl Exports {
    pub(super) fn scene_reset(&mut self) -> Self {
        // The menu owns an independent reference to AGERC. Resetting
        // the script module (4.24N 40BEB6) drops the call table while
        // the module's map and character state survive in this session.
        self.field.clear_bindings();
        Self {
            field: std::mem::take(&mut self.field),
            maximum: self.maximum,
            ..Default::default()
        }
    }
    pub(crate) fn load(&mut self, name: &str) -> Result<()> {
        self.loaded = false;
        self.length_slots.clear();
        self.field.clear_bindings();
        ensure!(
            name.eq_ignore_ascii_case("AGERC.DLL"),
            "unsupported AGE module {name}"
        );
        self.loaded = true;
        Ok(())
    }
}
impl Script {
    pub(super) fn agerc_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let slot = self.num(s, a[0])? as u32;
        if op == 0x14b {
            return Ok(Output::AgeModule(slot));
        }
        ensure!(
            slot < 100 && s.age.agerc.loaded,
            "invalid or unloaded AGERC slot {slot}"
        );
        // The 4.24J and 4.24N field libraries have identical map
        // handlers. The 4.38D library exports only the three shell APIs.
        let field_api = matches!(&self.bytes[..7], b"SYS4415" | b"SYS4422" | b"SYS4424");
        if op == 0x14c {
            let name = self.text(s, a[1])?;
            s.age.agerc.length_slots.remove(&slot);
            if field_api {
                s.age.agerc.field.bind(slot, &name)?;
                return Ok(Output::Continue);
            }
            ensure!(
                name == "_SetNameLenMax@20"
                    && matches!(
                        &self.bytes[..7],
                        b"SYS4450" | b"SYS4472" | b"SYS4482" | b"SYS4485" | b"SYS5502"
                    ),
                "unsupported AGERC export {name} on {}",
                String::from_utf8_lossy(&self.bytes[..7])
            );
            s.age.agerc.length_slots.insert(slot);
            return Ok(Output::Continue);
        }
        if op == 0x14d && field_api {
            return self.field_call(s, slot, a);
        }
        ensure!(
            op == 0x14d && s.age.agerc.length_slots.contains(&slot),
            "unbound AGERC export {slot}"
        );
        let result = self.key(a[1], false)?;
        let first = self.key(a[2], false)?;
        let n = self.num(s, a[3])?;
        ensure!(n > 0, "missing AGERC name limit");
        self.key(
            Arg(
                a[2].0,
                a[2].1
                    .checked_add(n as u32 - 1)
                    .context("AGERC cell overflow")?,
            ),
            false,
        )?;
        self.key(a[4], false)?;
        self.num(s, a[5])?;
        // 4.60B AGERC+0x1b10 consumes only the first cell.
        let limit = s.ints.get(&first).copied().unwrap_or(0);
        s.age.agerc.maximum = Some(u16::try_from(limit).context("AGERC name length limit")?);
        s.put(result, 0)?;
        Ok(Output::Continue)
    }
}

#[cfg(test)]
#[test]
fn pj_calculate_modal_name_editor_isolated_from_age_banks() {
    let mut s = State::default();
    let mut d = Dialog::pj_name(7);
    d.canvas = [800, 600];
    let frame = InputFrame::default();
    let ret = 0x40000000;
    s.put(ret, 54).unwrap();
    s.strings.insert(0, "stay".into());
    assert_eq!(d.rule.validate("あいうえお").unwrap().0, "あいうえ");
    assert_eq!(d.rule.validate("1234567あ").unwrap().0, "1234567");
    assert_eq!(d.rule.validate("🙂"), Err(UNENCODABLE));
    assert_eq!(
        d.handle(&mut s, frame, b::ENTER, "", "か").unwrap(),
        Step::Redraw
    );
    assert_eq!(s.ints[&ret], 54);
    assert_eq!(
        d.handle(&mut s, frame, b::ENTER, "香", "").unwrap(),
        Step::Redraw
    );
    assert_eq!(
        d.handle(&mut s, frame, b::ENTER, "", "").unwrap(),
        Step::Done
    );
    assert_eq!(s.ints[&ret], 1);
    let mut d = Dialog::pj_name(7);
    d.canvas = [800, 600];
    assert_eq!(
        d.handle(&mut s, frame, b::ESCAPE, "", "").unwrap(),
        Step::Done
    );
    assert_eq!(s.ints[&ret], 0);
    assert_eq!(s.strings[&0], "stay");
}
