// SPDX-License-Identifier: MPL-2.0
//! Typed cells are identified by bank and index, never by a host pointer.
use super::*;
use crysirror_core::service::buttons as b;
use std::collections::VecDeque;

const LIMIT: usize = 262144;

#[derive(Default, Serialize, Deserialize)]
struct Queue {
    values: VecDeque<i32>,
    next: usize,
}
#[derive(Serialize, Deserialize)]
struct Entry {
    deadline: u64,
    priority: i32,
    normal: i32,
    catch: i32,
}
#[derive(Default, Serialize, Deserialize)]
struct Schedule {
    entries: Vec<Entry>,
    next: usize,
    owner: Option<(u32, usize)>,
    start: u64,
    abort: Option<u32>,
    pending_abort: bool,
}
#[derive(Serialize, Deserialize)]
struct Timer {
    owner: u32,
    last: u64,
    interval: u32,
    target: i32,
    late: i32,
}
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Extra {
    #[serde(default)]
    timers: [Option<Timer>; 2],
    queues: [Queue; 10],
    stacks: [Vec<i32>; 10],
    schedule: Schedule,
    pub(super) clock: u64,
    mark: u64,
    #[serde(skip)]
    trigger: bool,
    seed: Option<u32>,
}

impl Extra {
    pub(super) fn random(&mut self) -> u32 {
        let seed = self
            .seed
            .unwrap_or(1)
            .wrapping_mul(214013)
            .wrapping_add(2531011);
        self.seed = Some(seed);
        (seed >> 16) & 0x7fff
    }
}
impl Display {
    pub(crate) fn advance_clock(&mut self, dt: u32, keys: u64) {
        self.extra.clock = self.extra.clock.saturating_add(dt as u64);
        self.extra.trigger = keys & (b::ENTER | b::SPACE | b::MOUSE_LEFT) != 0;
    }
}

pub(super) fn argc(op: u32) -> Option<u32> {
    Some(match op {
        0xcd | 0xcf | 0xd1 | 0xd3 => 0,
        0xcc => 2,
        0xce => 3,
        0xc8 | 0xd0 | 0xd2 | 0xd5 | 0x2eb | 0x132 | 0x137 | 0x13c => 1,
        0x60 | 0x63 | 0x133 | 0x135 | 0x136 | 0x138 | 0x13e | 0x191 | 0x1a6 | 0x1c8 | 0x1cd
        | 0x2c5 | 0x2c6 | 0x2ec => 2,
        0x61 | 0x62 | 0x66..=0x6b | 0x134 | 0x139 | 0x13d | 0x13f | 0x1b0 | 0x2d8 => 3,
        0xd4 | 0x12f | 0x2c7 | 0x2c8 => 4,
        0x12c => 5,
        0xd6 | 0x147 => 6,
        0x12e => 8,
        0x148 => 1,
        0x12d => 7,
        _ => return None,
    })
}

fn decimal(text: &str) -> i32 {
    let mut bytes = text
        .trim_start_matches(|c: char| c.is_ascii_whitespace())
        .as_bytes();
    let negative = bytes.first() == Some(&b'-');
    if matches!(bytes.first(), Some(b'-' | b'+')) {
        bytes = &bytes[1..];
    }
    bytes
        .iter()
        .copied()
        .take_while(u8::is_ascii_digit)
        .fold(0i32, |v, b| {
            let digit = (b - b'0') as i32;
            v.saturating_mul(10)
                .saturating_add(if negative { -digit } else { digit })
        })
}
fn slice(text: &str, start: i32, count: i32, by_char: bool, plain: bool) -> Result<String> {
    ensure!(start >= 0, "negative string position");
    let start = start as usize;
    if by_char {
        let end = start as i64 + count as i64;
        let end = if end < 1 { usize::MAX } else { end as usize };
        return Ok(text
            .chars()
            .skip(start)
            .take(end.saturating_sub(start))
            .collect());
    }
    let (bytes, _, loss) = encoding_rs::SHIFT_JIS.encode(text);
    ensure!(!loss, "string outside CP932");
    if plain {
        ensure!(start <= bytes.len(), "string position outside buffer");
    }
    let len = if count < 0 && plain {
        usize::MAX
    } else {
        count.max(0) as usize
    };
    let end = start.saturating_add(len).min(bytes.len());
    if end <= start {
        return Ok(String::new());
    }
    if plain {
        return sjis(&bytes[start..end]);
    }
    // Only copy whole CP932 characters contained in the requested span.
    let mut pos = 0;
    let mut out = String::new();
    for c in text.chars() {
        let n = if c.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&c) {
            1
        } else {
            2
        };
        if pos + n > end {
            break;
        }
        if pos >= start {
            out.push(c);
        }
        pos += n;
    }
    Ok(out)
}
impl Script {
    pub(super) fn pointer(&self, a: Arg) -> Result<u32> {
        ensure!(
            (12..=14).contains(&a.0)
                && a.1 < LIMIT as u32
                && a.1 < word(&self.bytes, 20 + 4 * (a.0 - 12) as usize)?,
            "invalid local pointer"
        );
        Ok((a.0 - 12) * LIMIT as u32 + a.1)
    }
    fn cell(&self, a: Arg) -> Result<(u32, u32)> {
        let k = match a.0 {
            3 | 9 => self.key(a, false)?,
            4 | 10 => self.float_key(a)?,
            5 | 11 => self.key(a, true)?,
            _ => bail!("not an addressable SYS cell {}", a.0),
        };
        Ok((a.0, k))
    }
    fn offset(&self, s: &State, a: Arg, i: u32) -> Result<u32> {
        let cell = Arg(a.0, a.1.checked_add(i).context("cell offset overflow")?);
        super::vector::check_offset(s, a, cell)?;
        self.key(cell, false)
    }
    fn tick_sequence(&self, s: &mut State, at: u32, abort: i32) -> Result<Output> {
        let ex = &mut s.age.extra;
        let seq = &mut ex.schedule;
        let owner = (s.module, s.frames.len());
        if let Some(old) = seq.owner {
            ensure!(old == owner, "timed sequence owner mismatch");
        } else {
            ensure!(
                abort == -1 || (abort as u32) < self.end,
                "invalid abort target"
            );
            seq.owner = Some(owner);
            seq.start = ex.clock;
            seq.abort = (abort != -1).then_some(abort as u32);
            seq.entries.sort_by_key(|e| (e.deadline, e.priority));
        }
        if seq.next + 1 >= seq.entries.len() {
            *seq = Schedule::default();
            return Ok(Output::Continue);
        }
        let e = &seq.entries[seq.next];
        let elapsed = ex.clock.saturating_sub(seq.start);
        seq.pending_abort |= seq.abort.is_some() && std::mem::take(&mut ex.trigger);
        if seq.pending_abort && e.deadline.saturating_sub(elapsed) >= 50 {
            s.pc = seq.abort.context("missing abort target")?;
            *seq = Schedule::default();
            return Ok(Output::Continue);
        }
        s.pc = at;
        if elapsed < e.deadline {
            return Ok(Output::Frame);
        }
        let dest = if elapsed > seq.entries[seq.next + 1].deadline {
            e.catch
        } else {
            e.normal
        };
        seq.next += 1;
        if seq.pending_abort {
            s.pc = seq.abort.context("missing abort target")?;
            *seq = Schedule::default();
        }
        if dest != -1 {
            ensure!((dest as u32) < self.end, "invalid callback target");
            s.call(dest as u32)?;
        }
        Ok(Output::Continue)
    }
    pub(super) fn extended(&self, s: &mut State, op: u32, a: [Arg; 11], at: u32) -> Result<Output> {
        let n = |i: usize| self.num(s, a[i]);
        let dst = |i: usize| self.key(a[i], false);
        match op {
            0x60 => {
                let bound = n(1)?;
                let r = s.age.extra.random() as i32;
                s.put(dst(0)?, r.checked_rem(bound).unwrap_or(0))?;
                ensure!(bound != 0, "zero rand bound");
            }
            0x61..=0x63 | 0x12c => {
                let key = self.pointer(a[0])?;
                let delta = match op {
                    0x61 => n(2)? as i64,
                    0x62 => -(n(2)? as i64),
                    0x12c => n(2)? as i64 * n(3)? as i64 + n(4)? as i64,
                    _ => 0,
                };
                let cell = Arg(a[1].0, u32::try_from(a[1].1 as i64 + delta)?);
                super::vector::check_offset(s, a[1], cell)?;
                self.cell(cell)?;
                ensure!((cell.0 % 6) + 9 == a[0].0, "pointer type mismatch");
                s.age.refs.insert(key, (cell.0, cell.1));
            }
            0x66..=0x6b => {
                let x = self.cell(a[1])?;
                let y = self.cell(a[2])?;
                ensure!(op < 0x68 || x.0 == y.0, "ordering unrelated storage banks");
                let v = match op {
                    0x66 => x == y,
                    0x67 => x != y,
                    0x68 => x < y,
                    0x69 => x <= y,
                    0x6a => x > y,
                    _ => x >= y,
                };
                s.put(dst(0)?, v as i32)?;
            }
            0xcc | 0xce => {
                let i = usize::from(op == 0xce);
                s.age.extra.timers[i] = Some(Timer {
                    owner: s.module,
                    last: s.age.extra.clock,
                    interval: (n(0)? as u32).max(i as u32),
                    target: n(1)?,
                    late: if i == 1 { n(2)? } else { -1 },
                });
            }
            0xcd | 0xcf => {
                let catch = op == 0xcf;
                let ex = &mut s.age.extra;
                let Some(t) = &mut ex.timers[usize::from(catch)] else {
                    return Ok(Output::Continue);
                };
                let elapsed = ex.clock.saturating_sub(t.last);
                if elapsed < t.interval as u64 && !s.age.messages.skipping() {
                    return Ok(Output::Continue);
                }
                t.last = ex.clock;
                let (owner, target, late) = (t.owner, t.target, t.late);
                let repeats = if catch {
                    (elapsed / u64::from(t.interval.max(1)))
                        .saturating_sub(1)
                        .min(128)
                } else {
                    0
                };
                let next = s.pc;
                s.call(next)?;
                ensure!(
                    s.module == owner,
                    "AGE Depth: timed callback owned by {owner}, running {}",
                    s.module
                );
                if repeats > 0 {
                    if late == -1 {
                        return Ok(Output::Continue);
                    }
                    ensure!((late as u32) < self.end, "invalid catch-up callback");
                    ensure!(
                        s.returns.len() + repeats as usize <= 256,
                        "callback return overflow"
                    );
                    if target != -1 {
                        ensure!((target as u32) < self.end, "invalid timed callback");
                        s.returns.push(target as u32);
                    }
                    s.returns
                        .extend(std::iter::repeat_n(late as u32, (repeats - 1) as usize));
                    s.pc = late as u32;
                } else if target == -1 {
                    s.returns.pop();
                } else {
                    ensure!((target as u32) < self.end, "invalid timed callback");
                    s.pc = target as u32;
                }
            }
            0xc8 | 0xd2 => {
                let duration = n(0)?.max(0) as u64;
                let ex = &mut s.age.extra;
                let remaining = if op == 0xd2 {
                    ex.mark.saturating_add(duration).saturating_sub(ex.clock)
                } else {
                    duration
                };
                if op == 0xd2 {
                    if remaining != 0 {
                        s.pc = at;
                        return Ok(Output::Frame);
                    }
                    ex.mark = ex.clock;
                } else {
                    s.scene.delay = remaining as u32;
                    s.scene.skippable = false;
                    return Ok(Output::Frame);
                }
            }
            0xd0 => s.put(dst(0)?, s.age.extra.clock as i32)?,
            0xd1 => s.age.extra.mark = s.age.extra.clock,
            0xd3 => s.age.extra.schedule = Schedule::default(),
            0xd4 | 0xd6 => {
                let (start, interval, count, priority, normal, catch) = if op == 0xd4 {
                    (-1, n(0)?, n(1)?, 100, n(2)?, n(3)?)
                } else {
                    (n(0)?, n(1)?, n(2)?, n(3)?, n(4)?, n(5)?)
                };
                let seq = &mut s.age.extra.schedule;
                ensure!(
                    seq.owner.is_none()
                        && interval >= 0
                        && count.max(0) as usize <= LIMIT.saturating_sub(seq.entries.len()),
                    "invalid timed callback sequence"
                );
                let interval = interval as u64;
                let mut deadline = if start < 0 {
                    seq.entries
                        .last()
                        .map_or(0, |e| e.deadline)
                        .saturating_add(interval)
                } else {
                    start as u64
                };
                for _ in 0..count {
                    seq.entries.push(Entry {
                        deadline,
                        priority,
                        normal,
                        catch,
                    });
                    deadline = deadline.saturating_add(interval);
                }
            }
            0xd5 => return self.tick_sequence(s, at, n(0)?),
            0x12d | 0x12e => {
                let read = |i: usize, j: u32| -> Result<i32> {
                    Ok(*s.ints.get(&self.offset(s, a[i], j)?).unwrap_or(&0))
                };
                let rect = |i: usize, base: u32, dx: i32, dy: i32| -> Result<[i32; 4]> {
                    Ok([
                        read(i, base)?.wrapping_add(dx),
                        read(i, base + 1)?.wrapping_add(dx),
                        read(i, base + 2)?.wrapping_add(dy),
                        read(i, base + 3)?.wrapping_add(dy),
                    ])
                };
                let [l, r, t, b] = rect(1, 0, n(2)?, n(3)?)?;
                let overlaps = |[x, y, u, v]: [i32; 4]| {
                    (y.wrapping_sub(l) | r.wrapping_sub(x) | v.wrapping_sub(t) | b.wrapping_sub(u))
                        >= 0
                };
                let result = if op == 0x12d {
                    i32::from(overlaps(rect(4, 0, n(5)?, n(6)?)?))
                } else {
                    let count = n(7)?.max(0) as u32;
                    ensure!(count as usize <= LIMIT, "rectangle table budget");
                    let mut result = -1;
                    for i in n(0)?.saturating_add(1).max(0) as u32..count {
                        if overlaps(rect(4, i * 4, read(5, i)?, read(6, i)?)?) {
                            result = i as i32;
                            break;
                        }
                    }
                    result
                };
                s.put(dst(0)?, result)?;
            }
            0x147 => {
                // ALTERNATE region fill. Evaluate intersections to the right
                // without division and count each shared vertex only once.
                let point = |i: u32| -> Result<(i128, i128)> {
                    let x = *s.ints.get(&self.offset(s, a[3], i)?).unwrap_or(&0);
                    let y = *s.ints.get(&self.offset(s, a[4], i)?).unwrap_or(&0);
                    Ok((x as i128, y as i128))
                };
                let (x, y, count) = (n(1)? as i128, n(2)? as i128, n(5)?.max(0) as u32);
                ensure!(count as usize <= LIMIT, "hit polygon vertex budget");
                let mut inside = false;
                if count >= 3 {
                    let mut prev = point(count - 1)?;
                    for i in 0..count {
                        let next = point(i)?;
                        let ((x0, y0), (x1, y1)) = if prev.1 <= next.1 {
                            (prev, next)
                        } else {
                            (next, prev)
                        };
                        if y0 <= y && y < y1 && (x - x0) * (y1 - y0) < (y - y0) * (x1 - x0) {
                            inside = !inside;
                        }
                        prev = next;
                    }
                }
                s.put(dst(0)?, inside as i32)?;
            }
            0x148 => s.put(dst(0)?, s.age.menu_delay as i32)?,
            0x12f | 0x1b0 | 0x2d8 => {
                let count = n(if op == 0x12f { 3 } else { 2 })?.max(0) as u32;
                ensure!(count as usize <= LIMIT, "cell range budget");
                let dest = a[usize::from(op == 0x1b0)];
                if count == 0 {
                    if op == 0x12f {
                        s.put(self.offset(s, dest, 0)?, 0)?;
                    }
                    return Ok(Output::Continue);
                }
                self.offset(s, dest, count - 1)?;
                let read =
                    |k, i| -> Result<i32> { Ok(*s.ints.get(&self.offset(s, k, i)?).unwrap_or(&0)) };
                let vals = match op {
                    0x12f => {
                        let mut items = Vec::with_capacity(count as usize);
                        for i in 0..count {
                            items.push((read(a[1], i)?.wrapping_add(read(a[2], i)?), i as i32));
                        }
                        items.sort_unstable();
                        items.into_iter().map(|(_, i)| i).collect::<Vec<_>>()
                    }
                    0x1b0 => (0..count)
                        .map(|i| read(a[0], i))
                        .collect::<Result<Vec<_>>>()?,
                    _ => vec![n(1)?; count as usize],
                };
                for (i, v) in vals.into_iter().enumerate() {
                    s.put(self.offset(s, dest, i as u32)?, v)?;
                }
            }
            0x132..=0x134 | 0x137..=0x139 | 0x13c..=0x13e => {
                let i = n(0)? as usize;
                // 4217D0 and siblings reject indices above 10 unsigned.
                // Stop at 10 rather than alias the adjacent native table.
                if i > 10 && op <= 0x139 && self.fixed_sys4_tables() {
                    eprintln!("AGE {op:#x}: invalid collection id {}", i as i32);
                    return Ok(Output::Continue);
                }
                ensure!(i < 10, "invalid collection id");
                let input = if matches!(op, 0x133 | 0x138) {
                    n(1)?
                } else {
                    0
                };
                let q = &mut s.age.extra.queues[i];
                let st = &mut s.age.extra.stacks[i];
                match op {
                    0x132 => *q = Queue::default(),
                    0x137 => *st = Vec::new(),
                    0x133 => {
                        ensure!(q.values.len() < LIMIT, "queue budget");
                        q.values.push_back(input);
                    }
                    0x138 => {
                        ensure!(st.len() < LIMIT, "stack budget");
                        st.push(input);
                    }
                    0x13c => q.next = 0,
                    0x13e => {
                        let total = q.values.len();
                        s.put(dst(1)?, total as i32)?;
                    }
                    _ => {
                        let item = match op {
                            0x134 => {
                                q.next = q.next.saturating_sub(1);
                                q.values.pop_front()
                            }
                            0x139 => st.pop(),
                            _ => {
                                let it = q.values.get(q.next).copied();
                                q.next += usize::from(it.is_some());
                                it
                            }
                        };
                        s.put(dst(1)?, i32::from(item.is_some()))?;
                        if let Some(v) = item {
                            s.put(dst(2)?, v)?;
                        }
                    }
                }
            }
            0x135 | 0x136 | 0x13f => {
                let bit = n(if op == 0x13f { 2 } else { 1 })?;
                if (0..32).contains(&bit) {
                    let mask = 1i32 << bit;
                    let v = match op {
                        0x135 => n(0)? | mask,
                        0x136 => n(0)? & !mask,
                        _ => i32::from(n(1)? & mask != 0),
                    };
                    s.put(dst(0)?, v)?;
                } else {
                    eprintln!("AGE {op:#x}: invalid bit {bit}");
                }
            }
            0x191 | 0x1cd => {
                if matches!(a[0].0, 4 | 10) {
                    let x = self.float(s, a[1])? as f32;
                    let v = if op == 0x191 { x.abs() } else { x.sqrt() };
                    s.floats.insert(self.float_key(a[0])?, v.to_bits());
                } else {
                    let x = n(1)?;
                    s.put(
                        dst(0)?,
                        if op == 0x191 {
                            x.wrapping_abs()
                        } else {
                            (x as f64).sqrt() as i32
                        },
                    )?;
                }
            }
            0x2eb => {
                s.strings
                    .insert(self.key(a[0], true)?, self.version.clone());
            }
            0x1c8 => {
                s.strings.insert(self.key(a[0], true)?, n(1)?.to_string());
            }
            0x1a6 | 0x2c5..=0x2c8 | 0x2ec => {
                let t = self.text(s, a[1])?;
                if matches!(op, 0x2c7 | 0x2c8) {
                    let part = slice(
                        &t,
                        n(2)?,
                        n(3)?,
                        op == 0x2c8,
                        self.bytes.starts_with(b"SYS4422") || self.bytes.starts_with(b"SYS4433"),
                    )?;
                    s.strings.insert(self.key(a[0], true)?, part);
                } else {
                    let v = match op {
                        0x2ec => decimal(&t),
                        0x2c6 => t.chars().count() as i32,
                        _ => {
                            let (buf, _, loss) = encoding_rs::SHIFT_JIS.encode(&t);
                            ensure!(!loss, "string outside CP932");
                            buf.len() as i32 / if op == 0x1a6 { 2 } else { 1 }
                        }
                    };
                    s.put(dst(0)?, v)?;
                }
            }
            _ => bail!("unsupported AGE opcode {op:#x}"),
        }
        Ok(Output::Continue)
    }
}
