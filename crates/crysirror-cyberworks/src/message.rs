// SPDX-License-Identifier: MPL-2.0
//! Text-window state only. The scene service paints and shapes the text.
//! 4864E0 and 486550 switch between two sets of title-specific metrics.
//! Portable bounds apply when those metrics have not been supplied.
use super::*;
/// Ordinary S records use a byte length and may include a trailing NUL.
/// Preserve the existing UTF-8 profile, including ASCII and translated text.
pub(super) fn plain_text(bytes: &[u8]) -> Result<String> {
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    ensure!(bytes.len() <= 1024, "S record too long");
    let text = if let Some(utf8) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        std::str::from_utf8(utf8)?.to_owned()
    } else if let Ok(text) = std::str::from_utf8(bytes) {
        text.to_owned()
    } else {
        crysirror_resource::text_stream::decode_shift_jis(bytes, 1024)?
    };
    ensure!(
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')),
        "unsupported S control"
    );
    Ok(text)
}

#[test]
fn ordinary_s_record_encodings() -> Result<()> {
    assert_eq!(plain_text(b"\x95\x5c\x82\xa0\0")?, "表あ");
    assert_eq!(plain_text("雪\n春".as_bytes())?, "雪\n春");
    assert_eq!(plain_text(b"\xef\xbb\xbfabc")?, "abc");
    assert!(plain_text(b"a\0b").is_err());
    assert!(plain_text(b"\x82").is_err());
    assert!(plain_text(b"\xef\xbb\xbf\x82\xa0").is_err());
    Ok(())
}

const PANEL: u32 = 0x18000;
const BODY: u32 = PANEL + 1;
const MARK: u32 = PANEL + 2;

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Message {
    #[serde(skip)]
    pub(super) layout: Option<[u32; 5]>,
    visible: bool,
    full: bool,
    saved: Option<bool>,
    #[serde(skip)]
    displayed: bool,
    #[serde(skip)]
    indicator: bool,
    text: String,
    // Byte offset on a scalar boundary, and next reveal deadline.
    #[serde(skip)]
    reveal: Option<(usize, u64)>,
    pending_clear: bool,
    pub(super) history: std::collections::VecDeque<(String, i32)>,
    current: Option<usize>,
    last_voice: Option<i32>,
    dirty: bool,
    saved_view: Option<(bool, bool)>,
}
impl Message {
    pub(super) fn with_layout(layout: Option<[u32; 5]>) -> Self {
        Self {
            layout,
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.text.len() <= 65536
                && self.history.len() <= 256
                && self.history.iter().all(|x| x.0.len() <= 65536)
                && self.current.is_none_or(|n| n < self.history.len()),
            "invalid saved message history"
        );
        Ok(())
    }
    // 48B500 / 48C180 count backwards from the latest entry, 487670
    // indexes its voice cue with the same offset. Keep the live text intact.
    pub(super) fn save_line(&mut self) {
        if self.dirty && !self.text.is_empty() {
            if self.history.len() == 256 {
                self.history.pop_back();
            }
            self.history
                .push_front((self.text.clone(), self.last_voice.unwrap_or(-1)));
            self.dirty = false;
        }
    }
    fn line(&self) -> &str {
        self.current
            .and_then(|n| self.history.get(n))
            .map_or(&self.text, |x| x.0.as_str())
    }
    // 45E1D0 makes the full current string visible. 456BB0 and
    // 45C370 also complete it before a page break or script call.
    pub fn finish(&mut self) -> bool {
        self.reveal.take().is_some()
    }
    pub fn begin_reveal(&mut self, added: &str, now: u64) {
        if !added.is_empty() && self.current.is_none() && self.reveal.is_none() {
            let first = self.text.len() - added.len();
            self.reveal = Some((first, now));
            self.advance(now);
        }
    }
    pub fn advance(&mut self, now: u64) -> bool {
        const STEP: u64 = 30;
        let Some((start, deadline)) = self.reveal else {
            return false;
        };
        if now < deadline {
            return false;
        }
        let ticks = ((now - deadline) / STEP + 1).min(65536);
        self.reveal = self.text[start..]
            .char_indices()
            .nth(ticks as usize)
            .map(|(i, _)| (start + i, deadline.saturating_add(ticks * STEP)));
        true
    }
    fn displayed_line(&self) -> &str {
        if self.current.is_none()
            && let Some((n, _)) = self.reveal
        {
            return &self.text[..n];
        }
        self.line()
    }
    pub fn wake(&self, until: VmYield) -> VmYield {
        if let Some((_, next)) = self.reveal {
            match until {
                VmYield::WaitForInput => VmYield::WaitUntil(next),
                VmYield::WaitUntil(t) => VmYield::WaitUntil(next.min(t)),
                _ => until,
            }
        } else {
            until
        }
    }
    pub fn voice(&self) -> Option<i32> {
        self.current
            .and_then(|n| self.history.get(n))
            .map(|x| x.1)
            .filter(|&v| v >= 0)
    }
    pub fn set_voice(&mut self, voice: i32) {
        self.last_voice = Some(voice);
    }
    pub fn render(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        [w, height]: [u32; 2],
    ) -> Result<()> {
        if !self.visible && !self.displayed {
            return Ok(());
        }
        let y = if self.full { 0 } else { height * 2 / 3 };
        let inset = (w / 30).min((height - y) / 4);
        let size = (height / 27).clamp(12, 48);
        let [left, top, width, lines, size] = self.layout.filter(|_| !self.full).unwrap_or([
            inset,
            y + inset,
            w - 2 * inset,
            height - y - 2 * inset,
            size,
        ]);
        let y = y.min(top);
        let layers = if self.visible {
            json!([{"op":"put","layer":{"id":PANEL,"order":[2,0],"rect":[0,y,w,height-y],
             "paint":{"kind":"solid","color":[0,0,0,176]}}},
             {"op":"put","layer":{"id":BODY,"order":[2,1],"rect":[left,top,width,lines],
             "paint":{"kind":"text","font":"default","size":size,"color":[255,255,255,255],"text":self.displayed_line()}}}])
        } else {
            json!([{"op":"remove","id":BODY},{"op":"remove","id":PANEL}])
        };
        h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":layers}))?)?;
        self.displayed = self.visible;
        Ok(())
    }
    pub fn indicate(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        [w, height]: [u32; 2],
        show: bool,
    ) -> Result<()> {
        let show = show && self.visible;
        if self.indicator == show {
            return Ok(());
        }
        let mark = if show {
            let size = (height / 36).clamp(8, 36);
            json!({"op":"put","layer":{"id":MARK,"order":[2,2],
                "rect":[w.saturating_sub(size*3),height.saturating_sub(size*2),size*2,size*2],
                "paint":{"kind":"text","font":"default","size":size,"color":[255,255,255,255],"text":"▼"}}})
        } else {
            json!({"op":"remove","id":MARK})
        };
        h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":[mark]}))?)?;
        self.indicator = show;
        Ok(())
    }
    pub fn hide(&mut self, h: &mut dyn HostServices, id: ClientId, size: [u32; 2]) -> Result<()> {
        self.visible = false;
        self.render(h, id, size)
    }
    pub(super) fn can_break_page(&self) -> bool {
        self.visible && !self.text.is_empty() && !self.pending_clear && self.current.is_none()
    }
    pub(super) fn clear(&mut self) {
        self.save_line();
        self.current = None;
        self.last_voice = None;
        self.finish();
        self.text.clear();
        self.pending_clear = false;
    }
    pub fn append(&mut self, text: &str) -> Result<()> {
        if self.pending_clear {
            self.clear();
        }
        ensure!(self.text.len() + text.len() <= 65536, "message text limit");
        self.dirty = true;
        self.text.push_str(text);
        self.visible = true;
        Ok(())
    }
    pub fn command(&mut self, op: i32, row: &Record, vars: &Vars) -> Result<()> {
        match op {
            // This build's handlers do not consume the optional legacy
            // effect number. Accept only a number when it is present.
            13 | 29 | 68 | 69 => {
                if !row.args.is_empty() {
                    row.numbers::<1>()?;
                } else {
                    row.expect::<0>()?;
                }
                self.visible = matches!(op, 13 | 68);
            }
            24 | 61 => {
                row.expect::<0>()?;
                self.clear();
            }
            30 => {
                row.expect::<0>()?;
                if self.pending_clear {
                    self.clear();
                }
            }
            53 | 95 => {
                row.expect::<0>()?;
                if op == 53 {
                    self.save_line();
                }
                if !self.history.is_empty() && (self.current.is_some() || op == 53) {
                    self.current = Some(match (self.current, op) {
                        (Some(i), 53) => (i + 1).min(self.history.len() - 1),
                        (Some(i), _) => i.saturating_sub(1),
                        _ => 0,
                    });
                    self.visible = true;
                }
            }
            55 => {
                row.expect::<0>()?;
                self.saved_view = Some((self.visible, self.full));
                self.save_line();
            }
            56 => {
                row.expect::<0>()?;
                if self.current.is_some() {
                    self.visible = true;
                }
            }
            57 => {
                row.expect::<0>()?;
                self.current = None;
                if let Some((visible, full)) = self.saved_view.take() {
                    self.visible = visible;
                    self.full = full;
                }
            }
            70 => {
                row.expect::<0>()?;
                self.finish();
                if !self.text.is_empty() {
                    self.pending_clear = true;
                }
            }
            80..=83 => {
                if op < 82 {
                    let [arg] = row.expect()?;
                    let effect = vars.value(arg);
                    ensure!(effect >= 0, "invalid message transition");
                    self.visible = true;
                } else {
                    row.expect::<0>()?;
                    self.saved = Some(self.full);
                }
                self.full = matches!(op, 80 | 82);
                self.clear();
            }
            84 => {
                row.expect::<0>()?;
                if let Some(saved) = self.saved.take() {
                    self.full = saved;
                    self.clear();
                }
            }
            _ => bail!("unknown message window command {op}"),
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use script::Arg::{Address, Number};
    #[test]
    fn window_switch_clear_and_restore() -> Result<()> {
        let mut m = Message::default();
        let vars = Vars::default();
        let run = |m: &mut Message, op, args: &[script::Arg]| {
            m.command(
                op,
                &Record {
                    op: Instruction::Command(op),
                    args: args.into(),
                    string: None,
                },
                &vars,
            )
        };
        run(&mut m, 13, &[Number(2)])?;
        m.append("A")?;
        run(&mut m, 29, &[Number(2)])?;
        assert!(!m.visible);
        run(&mut m, 68, &[Number(0)])?;
        assert!(m.visible);
        assert_eq!(m.text, "A");
        run(&mut m, 30, &[])?;
        assert_eq!(m.text, "A");
        run(&mut m, 70, &[])?;
        run(&mut m, 30, &[])?;
        assert!(m.text.is_empty());
        run(&mut m, 80, &[Address(2)])?;
        assert!(m.full);
        run(&mut m, 83, &[])?;
        assert!(!m.full);
        run(&mut m, 84, &[])?;
        assert!(m.full);
        run(&mut m, 81, &[Number(9999)])?;
        run(&mut m, 82, &[])?;
        assert!(m.full);
        run(&mut m, 84, &[])?;
        assert!(!m.full);
        run(&mut m, 69, &[Number(0)])?;
        assert!(!m.visible);
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn history_selection_preserves_live_text_and_voice() -> Result<()> {
    let mut m = Message::default();
    let vars = Vars::default();
    let cmd = |m: &mut Message, op| {
        m.command(
            op,
            &Record {
                op: Instruction::Command(op),
                args: Box::default(),
                string: None,
            },
            &vars,
        )
    };
    m.append("one")?;
    m.set_voice(11);
    cmd(&mut m, 24)?;
    m.append("two")?;
    m.set_voice(19);
    cmd(&mut m, 55)?;
    cmd(&mut m, 53)?;
    assert_eq!((m.line(), m.voice()), ("two", Some(19)));
    cmd(&mut m, 53)?;
    cmd(&mut m, 53)?;
    assert_eq!((m.line(), m.voice()), ("one", Some(11)));
    cmd(&mut m, 95)?;
    assert_eq!((m.line(), m.voice()), ("two", Some(19)));
    cmd(&mut m, 57)?;
    assert_eq!((m.line(), m.voice()), ("two", None));
    Ok(())
}

#[cfg(test)]
#[test]
fn reveal_operates_on_scalar_boundaries_and_explicit_finish() -> Result<()> {
    let mut m = Message::default();
    m.append("桐あA")?;
    m.begin_reveal("桐あA", 100);
    assert_eq!(m.displayed_line(), "桐");
    assert!(!m.advance(129));
    assert!(m.advance(130));
    assert_eq!(m.displayed_line(), "桐あ");
    assert_eq!(m.wake(VmYield::WaitForInput), VmYield::WaitUntil(160));
    assert!(m.finish());
    assert_eq!(m.displayed_line(), "桐あA");
    assert!(!m.advance(200));
    m.append("xy")?;
    m.begin_reveal("xy", 210);
    m.clear();
    assert_eq!(m.displayed_line(), "");
    Ok(())
}
