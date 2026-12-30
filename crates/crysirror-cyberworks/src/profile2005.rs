// SPDX-License-Identifier: MPL-2.0
//! 2005 tyou.exe: 4013D0 reads the record kind, 431780 dispatches M#,
//! 43FFB0 handles M$. Record numbers are also branch and return addresses.
//! Normalize operands in place without inserting synthetic instructions.
use super::*;
pub(super) use animation2005::{Animation, Sprites, animation};
use script::Arg::{self, Number as N};

// 4012C0 consumes the record tail. There is no inner size word in this ABI.
fn tail<'a>(raw: &mut &'a [u8]) -> Result<&'a [u8]> {
    let s = std::mem::take(raw);
    text(s)?;
    Ok(s)
}

// The two small counts in an annotated run are character counts, not CP932
// byte lengths. Retain both base and reading on a single line in the text
// service (including history and choices), without rendering control bytes.
pub(super) fn text(bytes: &[u8]) -> Result<String> {
    // These are control bytes outside the Shift_JIS lead/trail ranges.
    // A terminal FE marks an ordinary unannotated run. Each FF FF pair
    // precedes the two counted spans of a reading and its base.
    let raw = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    let raw = raw.strip_suffix(&[0xfe]).unwrap_or(raw);
    ensure!(
        raw.len() <= 1024 && !raw.ends_with(&[0xff]),
        "invalid 2005 text boundary"
    );
    let mut out = String::with_capacity(raw.len());
    for (index, part) in raw.split(|&b| b == 0xff).enumerate() {
        if index % 2 == 1 {
            ensure!(part.is_empty(), "invalid 2005 annotation marker");
            continue;
        }
        let decoded = crysirror_resource::text_stream::decode_shift_jis(part, 1024)?;
        let mut chars = decoded.chars();
        if index != 0 {
            let mut counted = || -> Result<String> {
                let n = chars
                    .next()
                    .filter(|c| matches!(*c, '\x01'..='\x07'))
                    .context("missing 2005 annotation count")?;
                let value = chars.by_ref().take(n as usize).collect::<String>();
                ensure!(
                    value.chars().count() == n as usize && !value.chars().any(char::is_control),
                    "invalid 2005 annotation"
                );
                Ok(value)
            };
            let reading = counted()?;
            out.push_str(&counted()?);
            out.push('（');
            out.push_str(&reading);
            out.push('）');
        }
        for c in chars {
            ensure!(
                !c.is_control() || matches!(c, '\n' | '\r' | '\t'),
                "unsupported 2005 S control"
            );
            out.push(c);
        }
    }
    Ok(out)
}

#[test]
fn text_controls_are_consumed_before_decoding() -> Result<()> {
    assert_eq!(text(b"x\x95\x5c\xfe")?, "x表");
    assert_eq!(
        text(b"a\xff\xff\x01r\x01B,\xff\xff\x02tz\x01Cz")?,
        "aB（r）,C（tz）z"
    );
    for bad in [
        b"a\xff".as_slice(),
        b"x\xffb",
        b"\x81\xfe",
        b"\xff\xff\x01r\x02x",
        b"\x01r\x01x",
    ] {
        assert!(text(bad).is_err());
    }
    Ok(())
}

fn command(op: i32, args: &[Arg], has_s: bool) -> bool {
    if has_s {
        return matches!(op, 59 | 60) && args.is_empty();
    }
    match op {
        12 | 20 => matches!(args, [N(_), N(_), N(_), N(_)]),
        13 | 29 | 68 | 69 => args.len() <= 1,
        14 | 38 | 88 | 89 => args.is_empty(),
        15 | 32 | 43 | 10000 => matches!(args, [N(_)]),
        // 441B70 resets the same latch as 441AF0, without playing a wipe.
        // The compiler can still emit an unused effect following this opcode.
        49 => matches!(args, [] | [N(_)]),
        50 => matches!(args, [N(_), N(_), N(_)]),
        112 => matches!(args, [N(_), N(_), N(_), N(_), N(_)]),
        113 => matches!(args, [N(_), N(_)]),
        0..=115 => scenario::signature(op, args, false),
        _ => false,
    }
}

pub(super) fn parse(bytes: &[u8]) -> Result<(Script, bool)> {
    let mut unique = false;
    let script = Script::parse_with(bytes, |raw| {
        let mut r = Record::parse_strings(raw, tail)?;
        let args = r.args.as_ref();
        match r.op {
            Instruction::Text(_) => {}
            Instruction::Label(n) => ensure!(
                n == 0 && args.is_empty() && r.string.is_none(),
                "invalid 2005 ML label"
            ),
            Instruction::Layer(slot) => {
                ensure!(
                    (0..4096).contains(&slot) && r.string.is_none(),
                    "invalid 2005 layer"
                );
                match args {
                    [N(0), effect] => {
                        unique = true;
                        r.args = Box::new([N(0), *effect, N(1)]);
                    }
                    [N(1), frame, pos @ N(_), effect, mode @ N(_)] => {
                        unique = true;
                        r.args = Box::new([N(1), N(0), *frame, *pos, *effect, *mode]);
                    }
                    [N(2 | 3), _, N(_), N(_), N(_)] => {}
                    _ => bail!("invalid 2005 M$ selector or operands"),
                }
            }
            Instruction::Command(op) => {
                ensure!(
                    command(op, args, r.string.is_some()),
                    "invalid 2005 M# {op} or operands"
                );
                unique |= !scenario::signature(op, args, r.string.is_some());
                match (op, args) {
                    // 4418F0 takes the voice ID without a separate speaker.
                    (43, [cue]) => r.args = Box::new([*cue, N(0)]),
                    (49, _) => r.args = Box::new([]),
                    // 441B80, 43B6A0: both wheel directions share one PC.
                    (50, [left, right, wheel]) => {
                        r.args = Box::new([*left, *right, *wheel, *wheel])
                    }
                    _ => {}
                }
            }
        }
        Ok(r)
    })?;
    Ok((script, unique))
}

impl Player {
    pub(super) fn command_2005(
        &mut self,
        h: &mut dyn HostServices,
        op: i32,
        r: &Record,
    ) -> Result<bool> {
        if matches!(op, 67 | 111 | 112) {
            // Existing f0 nodes may also have been restored from an old slot.
            // Reparent in place so a scene zoom includes their running tracks.
            let ops = self
                .stage
                .visible
                .keys()
                .map(|slot| json!({"op":"set_parent","id":slot+1,"parent":0}))
                .collect();
            stage::submit(h, self.id, ops)?;
        }
        match op {
            12 | 20 | 113 => self.legacy_picture(h, op, r)?,
            14 => {
                r.expect::<0>()?;
                self.stage.legacy.publish(h, self.id, &self.stage.masked)?;
                self.message.render(h, self.id, self.config.canvas)?;
            }
            15 | 25 | 27 => self
                .stage
                .legacy
                .remove(h, self.id, op, r.numbers::<1>()?[0])?,
            26 => self.stage.legacy.restore(h, self.id, &self.stage.masked)?,
            13 | 29 | 68 | 69 => {
                if matches!(op, 68 | 69) {
                    self.stage.masked.clear();
                    if op == 69 {
                        self.stage
                            .masked
                            .extend(self.config.masked_orders.iter().copied());
                    }
                    self.stage.refresh(h, self.id)?;
                }
                let effect = r.args.first().map_or(0, |&arg| self.vars.value(arg));
                let show = Record {
                    op: r.op,
                    args: Box::new([N(effect)]),
                    string: None,
                };
                self.message.command(op, &show, &self.vars)?;
                self.message.render(h, self.id, self.config.canvas)?;
                self.state = effect::transition(h, self.id, effect, None)?;
            }
            16 | 39 => {
                if op == 39 && r.numbers::<1>()?[0] < 0 {
                    self.legacy_picture(h, op, r)?;
                } else {
                    self.stage.legacy.reset_backdrop();
                    return Ok(false);
                }
            }
            35 => {
                self.message.hide(h, self.id, self.config.canvas)?;
                return Ok(false);
            }
            103 | 104 => {
                self.stage.pause(h.now_ms(), op == 103);
                return Ok(false);
            }
            // 441C80 clears the current line through 43FC30 before popping
            // the caller. The other return path completes its reveal.
            54 | 62 | 76 => {
                if op == 54 {
                    self.message.command(24, r, &self.vars)?;
                } else {
                    self.message.finish();
                }
                self.message.render(h, self.id, self.config.canvas)?;
                return Ok(false);
            }
            32 => {
                let [effect] = r.numbers()?;
                if !self.stage.visible.is_empty() {
                    self.stage.refresh(h, self.id)?;
                    self.state = effect::transition(h, self.id, effect, None)?;
                }
            }
            // 431780 selects the empty native handler for these four entries.
            38 | 60 | 88 | 89 => {}
            49 => self.stage.masked.clear(),
            59 => self.slots.caption = r.string.as_deref().context("expected caption")?.to_vec(),
            112 => {
                self.state = State::LegacyTransition(transition2005::Transition::camera(
                    r.numbers()?,
                    h.now_ms(),
                )?)
            }
            // 443E30 counts the marker and records whether fast advance was
            // active. Any BBS side effects use an external service.
            10000 => {
                let [key] = r.numbers()?;
                let entry = self.flags.counters.entry(u16::try_from(key)?).or_default();
                entry.0 = entry.0.wrapping_add(1);
                entry.1 = self.skip.advancing();
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[test]
fn dispatch_431780_has_115_numeric_cases_and_one_counter() {
    use script::Arg::Address as A;
    let shapes: &[(&[i32], &[Arg])] = &[
        (
            &[
                14, 17, 21, 24, 26, 30, 33, 34, 38, 45, 49, 51, 52, 53, 54, 55, 56, 57, 58, 61, 62,
                65, 66, 67, 70, 71, 73, 74, 75, 76, 82, 83, 84, 85, 86, 87, 88, 89, 95, 97, 98, 99,
                101, 102, 103, 104, 107, 108,
            ],
            &[],
        ),
        (
            &[
                0, 1, 2, 9, 10, 13, 15, 16, 18, 22, 23, 25, 27, 29, 31, 32, 35, 39, 41, 43, 44, 46,
                47, 48, 68, 69, 77, 80, 81, 90, 92, 93, 94, 106, 109, 114, 10000,
            ],
            &[N(1)],
        ),
        (&[11, 37, 72, 79, 96, 105, 113, 115], &[N(1); 2]),
        (&[36, 40, 50, 91, 100, 110, 111], &[N(1); 3]),
        (&[12, 20], &[N(1); 4]),
        (&[112], &[N(1); 5]),
        (&[19, 42], &[A(1), N(1)]),
        (&[28], &[N(1), A(1), N(1)]),
        (&[63, 64], &[A(1)]),
        (&[3], &[A(1), A(2)]),
        (&[4, 5, 6, 7], &[A(1), A(2), N(1)]),
        (&[8], &[A(1), N(61), N(1), N(1)]),
    ];
    let mut all = std::collections::BTreeSet::new();
    for &(codes, args) in shapes {
        for &op in codes {
            assert!(command(op, args, false), "M# {op}");
            assert!(all.insert(op));
        }
    }
    for op in [59, 60] {
        assert!(command(op, &[], true));
        assert!(all.insert(op));
    }
    assert_eq!(all.len(), 116);
    for op in 0..=115 {
        assert_eq!(all.contains(&op), op != 78);
    }
    for op in [-1, 78, 116, 170, 9999] {
        assert!(!command(op, &[], false));
    }
}
