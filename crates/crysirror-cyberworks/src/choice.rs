// SPDX-License-Identifier: MPL-2.0
//! 45C570/45C5B0, 45BAA0/45BC40 and 45C0B0 collect a menu, one
//! numbered S record at a time. 4650C0 selects the stored number (not
//! the row index), 469670 uses the independent right-button value.
use super::*;
use crysirror_core::service::EngineQuery;
use serde_json::Value;

const MENU: u32 = 1;
const DIALOG: u32 = 2;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Family {
    Inline,
    Popup,
    Illustrated,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum ResultMode {
    Assign(i32),
    Jump,
}
pub(super) struct Choice {
    family: Family,
    mode: Option<ResultMode>,
    next: Option<i32>,
    items: Vec<(i32, String)>,
    cancel: Option<i32>,
    origin: Option<[i32; 2]>,
}

fn ui(h: &mut dyn HostServices, id: ClientId, ops: Value) -> Result<()> {
    h.submit_engine(id, 1, &serde_json::to_vec(&json!({"ui":ops}))?)?;
    Ok(())
}
fn events(h: &mut dyn HostServices, id: ClientId, query: EngineQuery) -> Result<Vec<Value>> {
    Ok(serde_json::from_slice(&h.query_engine(id, query)?)?)
}
impl Choice {
    fn new(op: i32, r: &Record) -> Result<Self> {
        let (family, origin) = match op {
            17 | 21 => {
                r.expect::<0>()?;
                (Family::Inline, None)
            }
            40 | 91 | 127 | 134 => {
                let [x, y, _delay] = if op == 127 {
                    let [x, y, delay, _style] = r.numbers()?;
                    [x, y, delay]
                } else {
                    r.numbers()?
                };
                let origin = ([x, y] != [9999; 2]).then_some([x, y]);
                (
                    if op == 134 {
                        Family::Illustrated
                    } else {
                        Family::Popup
                    },
                    origin,
                )
            }
            _ => bail!("invalid menu opener {op}"),
        };
        let mode = matches!(op, 21 | 91).then_some(ResultMode::Jump);
        Ok(Self {
            family,
            mode,
            origin,
            next: None,
            items: Vec::new(),
            cancel: None,
        })
    }

    fn check(&self, op: i32) -> Result<()> {
        let family = match op {
            18 | 19 | 22 | 23 => Family::Inline,
            41 | 42 | 90 | 92..=94 | 128 | 129 => Family::Popup,
            135 | 136 => Family::Illustrated,
            _ => bail!("not a choice command {op}"),
        };
        ensure!(self.family == family, "wrong choice group for {op}");
        Ok(())
    }

    fn tag(&mut self, op: i32, r: &Record, vars: &Vars) -> Result<()> {
        self.check(op)?;
        let value = if op == 128 {
            let [number, condition] = r.expect()?;
            // The 45B9A0 handler reads the optional operand but does
            // not branch on the value in this profile.
            let _ = vars.value(condition);
            number.number()?
        } else {
            r.numbers::<1>()?[0]
        };
        if matches!(op, 90 | 94) {
            self.cancel = (value != -1).then_some(value);
        } else {
            ensure!(self.next.is_none(), "missing choice label");
            self.next = Some(value);
        }
        Ok(())
    }

    pub fn label(&mut self, s: &str) -> Result<()> {
        let value = self.next.take().context("choice without a number")?;
        ensure!(
            self.items.len() < 256 && !s.is_empty(),
            "invalid choice label"
        );
        self.items.push((value, s.to_owned()));
        Ok(())
    }

    fn finish(&mut self, op: i32, r: &Record) -> Result<()> {
        self.check(op)?;
        ensure!(
            !self.items.is_empty() && self.next.is_none(),
            "incomplete menu"
        );
        let dest = match op {
            23 | 93 => {
                r.numbers::<1>()?;
                ResultMode::Jump
            }
            129 => ResultMode::Assign(r.expect::<1>()?[0].address()?),
            _ => {
                let [address, style] = r.expect()?;
                style.number()?;
                ResultMode::Assign(address.address()?)
            }
        };
        ensure!(
            matches!(dest, ResultMode::Jump) == self.mode.is_some(),
            "unexpected choice mode"
        );
        self.mode = Some(dest);
        Ok(())
    }
    fn open(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        [w, height]: [u32; 2],
    ) -> Result<()> {
        // Use a modal widget tree so the owner receives cancel edges
        // along with activation, including when the host consumes input.
        let count = u32::try_from(self.items.len())?;
        let row = (height / 20).clamp(16, 72).min((height / count).max(1));
        let size = (row * 2 / 3).clamp(8, 48);
        let width = (size * 24).min(w);
        let extent = row * count;
        let [x, y] = self.origin.unwrap_or([
            (w - width) as i32 / 2,
            height.saturating_sub(extent) as i32 / 2,
        ]);
        let x = x.clamp(0, (w - width) as i32);
        let y = y.clamp(0, height.saturating_sub(extent) as i32);
        let mut ops = vec![json!({"op":"put","widget":{
            "id":MENU,"kind":"panel","rect":[x,y,width,extent],"modal":true,
            "key_event_scope":true,"key_events":[{"buttons":buttons::MOUSE_RIGHT|buttons::ESCAPE,"event":"cancel"}]
        }})];
        for (i, (_, label)) in self.items.iter().enumerate() {
            ops.push(json!({"op":"put","widget":{
                "id":MENU+1+i as u32,"kind":"button","parent":MENU,
                "rect":[0,i as u32*row,width,row],"text":label,"font":"default",
                "text_size":size,"activate_on_press":true
            }}));
        }
        ops.push(json!({"op":"focus","id":MENU+1}));
        ui(h, id, Value::Array(ops))
    }
    fn resolve(
        &self,
        row: Option<usize>,
        p: &Script,
        cursor: &mut Cursor,
        vars: &mut Vars,
    ) -> Result<bool> {
        let Some(value) = (match row {
            Some(n) => Some(self.items.get(n).context("invalid menu selection")?.0),
            None => self.cancel,
        }) else {
            return Ok(false);
        };
        match self.mode.context("choice without result mode")? {
            ResultMode::Assign(addr) => vars.set(addr, value)?,
            // 46A550 walks the scenario only forward.
            ResultMode::Jump => {
                let pc = index(p, value)?;
                ensure!(pc >= cursor.pc, "backward choice jump");
                cursor.pc = pc;
            }
        }
        Ok(true)
    }
}

impl Player {
    pub(super) fn choice_command(
        &mut self,
        h: &mut dyn HostServices,
        op: i32,
        r: &Record,
    ) -> Result<()> {
        match op {
            17 | 21 | 40 | 91 | 127 | 134 => {
                ensure!(self.choice.is_none(), "nested menus");
                self.skip.end();
                self.choice = Some(Choice::new(op, r)?);
            }
            18 | 22 | 41 | 90 | 92 | 94 | 128 | 135 => self
                .choice
                .as_mut()
                .context("choice outside menu")?
                .tag(op, r, &self.vars)?,
            _ => {
                let menu = self.choice.as_mut().context("missing menu")?;
                menu.finish(op, r)?;
                menu.open(h, self.id, self.config.canvas)?;
                self.state = State::Menu;
            }
        }
        Ok(())
    }
    pub(super) fn poll_menu(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let menu = self.choice.as_ref().context("missing active menu")?;
        for event in events(h, self.id, EngineQuery::UiSubtreeEvents(MENU))? {
            let selection = match event["kind"].as_str() {
                Some("activate") => Some(usize::try_from(
                    event["widget"]["id"]
                        .as_u64()
                        .and_then(|v| v.checked_sub(u64::from(MENU + 1)))
                        .context("invalid button ID")?,
                )?),
                Some("cancel") if !self.flags.lock_right => None,
                _ => continue,
            };
            if menu.resolve(
                selection,
                self.program.as_deref().context("missing program")?,
                &mut self.cursor,
                &mut self.vars,
            )? {
                ui(h, self.id, json!([{"op":"remove","id":MENU}]))?;
                self.choice = None;
                self.state = State::Running;
                break;
            }
        }
        Ok(())
    }

    pub(super) fn prompt(&mut self, h: &mut dyn HostServices, op: i32) -> Result<()> {
        let (message, question) = match op {
            170 => (
                "Open the game page at www.cyberworks.jp in your browser?",
                true,
            ),
            86 => self.slots.quick_prompt(self.config.profile == "2005"),
            65 => ("Return to the title screen?", true),
            75 => ("SYS STOP", false),
            117 if self.skip.no_choices => ("There are no more choices.", false),
            117 | 153 => ("Skip to the next choice?", true),
            119 => ("Skip to the next unread page or choice?", true),
            _ => bail!("unknown dialog command {op}"),
        };
        let buttons = if question {
            json!([{"id":1,"label":"Yes"},{"id":2,"label":"No"}])
        } else {
            json!([{"id":1,"label":"OK"}])
        };
        ui(
            h,
            self.id,
            json!([{"op":"open_dialog","dialog":{
                "id":DIALOG,"title":"Cyberworks","message":message,"buttons":buttons,"default":if op==170{2}else{1},
                "cancel":if question{2}else{1},"font":"default","text_size":(self.config.canvas[1]/30).clamp(12,64)
            }}]),
        )?;
        self.state = State::Dialog(if question { op } else { 75 });
        Ok(())
    }
    pub(super) fn poll_prompt(&mut self, h: &mut dyn HostServices, op: i32) -> Result<()> {
        if let Some(value) = events(h, self.id, EngineQuery::DialogEvents)?
            .into_iter()
            .find(|e| e["kind"] == "dialog_result" && e["widget"]["id"] == DIALOG)
            .and_then(|e| e["value"].as_f64())
        {
            if op == 170 && value == 1. {
                // 45A690 always targets this URL. There is no script path,
                // command line, or arbitrary shell operation.
                let req = crysirror_core::service::DesktopRequest::OpenUrl {
                    url: "http://www.cyberworks.jp/tink/gguignol/tenpo.html".into(),
                };
                req.validate()?;
                self.state = State::Desktop(h.begin_desktop_request(self.id, req)?);
            } else if op == 86 && value == 1. {
                self.quick_load(h)?;
            } else if op == 65 && value == 1. {
                self.restart(h)?;
            } else {
                if value == 1. && matches!(op, 117 | 119 | 153) {
                    if op == 153 {
                        self.slots.callback = Default::default();
                        self.channels.stop(h, 1, 0.)?;
                    }
                    self.skip.begin(op);
                }
                self.state = State::Running;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use script::Arg::{Address as A, Number as N};
    fn args(a: &[script::Arg]) -> Record {
        Record {
            op: Instruction::Label(0),
            args: a.into(),
            string: None,
        }
    }
    #[test]
    fn choice_tag_modes_and_cancel_are_independent() -> Result<()> {
        let mut vars = Vars::default();
        let mut cursor = Cursor::default();
        let p = Script::parse(&b"\x07\0\0\0MLN\0\0\0\0".repeat(8))?;
        for (op, item, confirm, cancel) in [
            (17, 18, 19, None),
            (21, 22, 23, None),
            (40, 41, 42, Some(90)),
            (91, 92, 93, Some(94)),
            (134, 135, 136, None),
            (127, 128, 129, None),
        ] {
            let jump = matches!(op, 21 | 91);
            let mut c = Choice::new(
                op,
                &if op == 127 {
                    args(&[N(9999); 4])
                } else if op < 40 {
                    args(&[])
                } else {
                    args(&[N(9999); 3])
                },
            )?;
            let tag = if item == 128 {
                args(&[N(4), A(2)])
            } else {
                args(&[N(4)])
            };
            c.tag(item, &tag, &vars)?;
            c.label("A")?;
            if let Some(cmd) = cancel {
                c.tag(cmd, &args(&[N(6)]), &vars)?;
            }
            c.finish(
                confirm,
                &match confirm {
                    23 | 93 => args(&[N(0)]),
                    129 => args(&[A(1)]),
                    _ => args(&[A(1), N(0)]),
                },
            )?;
            cursor.pc = 1;
            vars.set(1, 0)?;
            assert!(c.resolve(Some(0), &p, &mut cursor, &mut vars)?);
            assert_eq!(
                if jump {
                    cursor.pc as i32
                } else {
                    vars.value(A(1))
                },
                4
            );
            assert_eq!(
                c.resolve(None, &p, &mut cursor, &mut vars)?,
                cancel.is_some()
            );
            if cancel.is_some() {
                assert_eq!(
                    if jump {
                        cursor.pc as i32
                    } else {
                        vars.value(A(1))
                    },
                    6
                );
            }
            assert!(c.resolve(Some(1), &p, &mut cursor, &mut vars).is_err());
        }
        Ok(())
    }
}
