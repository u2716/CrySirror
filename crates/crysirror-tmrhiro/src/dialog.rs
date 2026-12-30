// SPDX-License-Identifier: MPL-2.0
//! Common scene overlays for the modal commands. Committed text belongs
//! to the host presenter; only CP932 names are stored by the VM.
use super::*;
use crysirror_core::service::{TextInputSessionHandle, TextInputSessionSpec};

pub const ACCEPT: [i32; 4] = [190, 394, 190, 40];
pub const CANCEL: [i32; 4] = [420, 394, 190, 40];
pub enum Dialog {
    QuickLoad,
    QuickEmpty,
    Options(usize, bool),
    Quit,
    Names {
        handle: TextInputSessionHandle,
        limits: Vec<u8>,
        fields: [String; 3],
        index: usize,
    },
}
pub fn substitute(s: &str, names: &[String; 3]) -> String {
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '＄'
            && let Some(i) = ['α', 'β', 'γ'].iter().position(|t| Some(t) == chars.peek())
            && !names[i].is_empty()
        {
            result.push_str(&names[i]);
            chars.next();
        } else {
            result.push(c);
        }
    }
    result
}
impl Player {
    pub fn open_dialog(&mut self, h: &mut dyn HostServices, op: u8, b: &[u8]) -> Result<()> {
        let dialog = match op {
            0xa3 => Dialog::Quit,
            0xa6 => Dialog::Options(0, false),
            0xaa => {
                let [n, rest @ ..] = b else {
                    bail!("empty name dialog")
                };
                ensure!(
                    (1..=3).contains(n) && rest.len() == usize::from(*n),
                    "name field count"
                );
                let mut limits = vec![];
                for &v in rest {
                    ensure!((21..=39).contains(&v), "name byte limit");
                    limits.push(v - 20);
                }
                let handle = h.open_text_input_session(
                    self.id,
                    TextInputSessionSpec {
                        capture: true,
                        cursor_area: Some([218, 260, 360, 36]),
                        max_committed_bytes: 1024,
                        ..Default::default()
                    },
                )?;
                Dialog::Names {
                    handle,
                    limits,
                    fields: self.names.clone(),
                    index: 0,
                }
            }
            _ => bail!("unknown dialog"),
        };
        self.stage.dialog(&dialog, &self.levels, &self.vars);
        self.wait = Wait::Dialog(dialog);
        Ok(())
    }
    pub fn dialog_input(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<()> {
        let Wait::Dialog(dialog) = &mut self.wait else {
            unreachable!()
        };
        let b = input.buttons_pressed;
        let click = b & buttons::MOUSE_LEFT != 0;
        let cancel = b & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0
            || click && stage::message::hit(input, CANCEL);
        let confirm =
            !cancel && (b & buttons::ENTER != 0 || click && stage::message::hit(input, ACCEPT));
        let resume = matches!(
            dialog,
            Dialog::Options(_, true) | Dialog::QuickLoad | Dialog::QuickEmpty
        );
        match dialog {
            Dialog::QuickLoad if confirm => {
                self.stage.close_picker();
                return self.slot_io(h, 900, false, true, true);
            }
            Dialog::Quit if confirm => {
                self.stage.close_picker();
                self.quit(h)?;
                return Ok(());
            }
            Dialog::Options(index, _) if !cancel && !confirm => {
                if b & buttons::UP != 0 {
                    *index = (*index + 6) % 7;
                }
                if b & buttons::DOWN != 0 {
                    *index = (*index + 1) % 7;
                }
                let slider = click
                    && (340..600).contains(&input.pointer_x)
                    && (204..386).contains(&input.pointer_y);
                if slider {
                    *index = ((input.pointer_y - 204) / 26) as usize;
                }
                if *index >= 4 {
                    if slider || b & (buttons::LEFT | buttons::RIGHT | buttons::SPACE) != 0 {
                        self.stage
                            .switch_variant(&mut self.vars, (*index - 3) as u8);
                    }
                } else {
                    let v = &mut self.levels[*index];
                    let old = *v;
                    if slider {
                        *v = ((input.pointer_x - 340) * 10 / 259) as u8;
                    }
                    if b & buttons::LEFT != 0 {
                        *v = v.saturating_sub(1);
                    }
                    if b & buttons::RIGHT != 0 {
                        *v = (*v + 1).min(10);
                    }
                    if *v != old
                        && (self.audio.is_pending(*index as u32)
                            || h.audio_playing(self.id, *index as u32)?)
                    {
                        self.audio.gain(
                            h,
                            *index as u32,
                            self.gains[*index] * f32::from(*v) / 10.,
                            0.,
                        )?;
                    }
                }
            }
            Dialog::Names {
                handle,
                limits,
                fields,
                index,
            } => {
                let queue = h.take_text_input_committed(self.id, *handle)?;
                let field = &mut fields[*index];
                if b & buttons::BACKSPACE != 0 {
                    field.pop();
                }
                if b & buttons::DELETE != 0 {
                    field.clear();
                }
                for c in queue.chars().filter(|c| !c.is_control()) {
                    let mut next = field.clone();
                    next.push(c);
                    let (bytes, _, bad) = encoding_rs::SHIFT_JIS.encode(&next);
                    if !bad && bytes.len() <= limits[*index] as usize {
                        *field = next;
                    }
                }
                if confirm && !cancel {
                    if field.is_empty() {
                        return Ok(());
                    }
                    if *index + 1 < limits.len() {
                        *index += 1;
                        self.stage.dialog(dialog, &self.levels, &self.vars);
                        return Ok(());
                    }
                    self.names = fields.clone();
                    self.vars.assign(if self.names[0] == self.defaults[0] {
                        b"\x01\x02$sys255 0"
                    } else {
                        b"\x01\x02$sys255 1"
                    })?;
                }
                if cancel || confirm {
                    h.release_text_input_session(self.id, *handle)?;
                }
            }
            _ => {}
        }
        if cancel || confirm {
            self.stage.close_picker();
            self.wait = if resume { Wait::Key } else { Wait::Run };
        } else {
            self.stage.dialog(dialog, &self.levels, &self.vars);
        }
        Ok(())
    }
}
