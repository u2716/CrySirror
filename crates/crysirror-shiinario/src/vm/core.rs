// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Flow, calls between slots, tasks, variables, arithmetic, memory, strings.

use std::collections::HashMap;
use std::rc::Rc;

use super::{Context, FAIL, Instruction, NEXT, QUIT, R, SLOTS, STACK_SIZE, Table, Vm, memory};

type Scope = HashMap<Rc<str>, (i32, i32)>;

pub struct State {
    /// "local" declarations of every slot, innermost last.
    scopes: Vec<Vec<Scope>>,
    globals: Scope,
    /// Blocks of scopes that were left, by size.
    free: HashMap<i32, Vec<i32>>,
    top: i32,
    case: i32,
    pub seed: u32,
    /// The seed that 03AE was given last.
    given: i32,
    /// AA82 ran: without it file writes do nothing.
    pub writes: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            scopes: (0..=SLOTS).map(|_| Vec::new()).collect(),
            globals: Scope::new(),
            free: HashMap::new(),
            top: memory::NAMED,
            case: 0,
            seed: 1,
            given: 0,
            writes: false,
        }
    }
}

/// Where the globals hold a counter of 0320, below every address in use.
fn counter(n: i32) -> Option<i32> {
    (0..256).contains(&n).then_some(0x100 + n * 4)
}

impl Vm {
    fn allocate_named(&mut self, count: i32) -> R {
        let size = count.max(1).saturating_mul(4);
        if let Some(at) = self.vars.free.get_mut(&size).and_then(Vec::pop) {
            self.mem.fill(at, size, 0);
            return Ok(at);
        }
        let at = self.vars.top;
        if size > memory::NAMED + 0x0100_0000 - at {
            return Err(self.error(0, "Named variables fill their memory"));
        }
        self.vars.top += size;
        Ok(at)
    }

    /// Leave the last `n` scopes of a slot, or all of them for a negative `n`.
    pub(crate) fn leave_scopes(&mut self, slot: usize, n: i32) {
        let v = &mut self.vars;
        let Some(scopes) = v.scopes.get_mut(slot) else { return };
        let keep = if n < 0 { 0 } else { scopes.len().saturating_sub(n as usize) };
        for scope in scopes.drain(keep..) {
            for (at, count) in scope.into_values() {
                v.free.entry(count.max(1).saturating_mul(4)).or_default().push(at);
            }
        }
    }

    /// "name" or "name[index]" as its parts.
    fn split(text: &str) -> (&str, Option<&str>) {
        let Some(open) = text.find('[') else { return (text, None) };
        let close = text.rfind(']').filter(|c| *c > open).unwrap_or(text.len());
        (text[..open].trim(), Some(&text[open + 1..close]))
    }

    fn declared(&mut self, c: usize, text: &str) -> R<(Rc<str>, i32)> {
        let (name, size) = Self::split(text);
        let count = match size {
            None => 1,
            Some(s) => match s.trim().parse::<i32>() {
                Ok(n) => n,
                Err(_) => super::calc::to_int(self.calculate(c, s)?),
            },
        };
        Ok((name.trim().into(), count.max(1)))
    }

    /// Address of a named variable. A new name becomes a global.
    pub fn named(&mut self, c: usize, text: &str) -> R {
        let (name, index) = Self::split(text);
        let index = match index {
            Some(s) => super::calc::to_int(self.calculate(c, s)?),
            None => 0,
        };
        let found = self.vars.scopes[c].iter().rev().find_map(|s| s.get(name));
        let at = match found.or_else(|| self.vars.globals.get(name)) {
            Some(v) => v.0,
            None => {
                let at = self.allocate_named(1)?;
                self.vars.globals.insert(name.into(), (at, 1));
                at
            }
        };
        Ok(at.wrapping_add(index.wrapping_mul(4)))
    }

    /// rand() of the Microsoft C runtime.
    pub fn rand(&mut self) -> i32 {
        self.vars.seed = self.vars.seed.wrapping_mul(214_013).wrapping_add(2_531_011);
        (self.vars.seed >> 16 & 0x7fff) as i32
    }

    fn branch(&mut self, c: usize, i: &Instruction, test: fn(i32, i32, i32) -> bool) -> R {
        let [x, y] = self.vs(c, i)?;
        if !test(x, y, i.raw[0]) {
            self.slots[c].pc = self.slots[c].base.wrapping_add(i.raw[1]);
        }
        Ok(NEXT)
    }

    /// The second operand becomes f(first, second).
    fn binary(&mut self, c: usize, i: &Instruction, f: fn(i32, i32) -> i32) -> R {
        let [a, b] = self.vs(c, i)?;
        self.set(c, i, 1, f(a, b))
    }

    fn slot_of(&mut self, c: usize, i: &Instruction, k: usize) -> R<Option<usize>> {
        let n = self.v(c, i, k)?;
        Ok(usize::try_from(n).ok().filter(|n| *n <= SLOTS))
    }

    fn enter(&mut self, c: usize, target: Target) -> R {
        let (base, pc) = (self.slots[c].base, self.slots[c].pc);
        self.push(c, base)?;
        self.push(c, pc)?;
        match target {
            Target::Label(at) => self.slots[c].pc = at,
            Target::Slot(s) => {
                self.slots[c].base = self.slots[s].code_base;
                self.slots[c].pc = self.slots[s].entry;
            }
        }
        Ok(NEXT)
    }

    fn call(&mut self, c: usize, i: &Instruction, to_slot: bool) -> R {
        let o = &i.args[0];
        // GETADR of the result, where a constant 0 means no result.
        let result = if matches!(o.kind, 4 | 5) { self.value(c, o)? } else { self.address(c, o)? };
        let target = self.v(c, i, 1)?;
        let n = i.raw[0] as usize;
        let top = self.slots[c].frame_top;
        if top + n + 2 > self.slots[c].frames.len() {
            return Err(self.error(c, "callmod frames overflow"));
        }
        for k in (1..=n).rev() {
            let v = self.v(c, i, 2 + n - k)?;
            self.slots[c].frames[top + k] = v;
        }
        let s = &mut self.slots[c];
        s.frames[top] = result;
        s.frames[top + n + 1] = n as i32;
        s.frame_top = top + n + 2;
        if !to_slot {
            return self.enter(c, Target::Label(target));
        }
        match usize::try_from(target).ok().filter(|t| *t <= SLOTS) {
            Some(t) => self.enter(c, Target::Slot(t)),
            None => Ok(FAIL),
        }
    }

    fn compare(&self, a: i32, b: i32, fold: bool) -> i32 {
        let mut k = 0;
        loop {
            let (mut x, mut y) = (self.mem.u8(a.wrapping_add(k)), self.mem.u8(b.wrapping_add(k)));
            if fold {
                x.make_ascii_lowercase();
                y.make_ascii_lowercase();
            }
            if x != y || x == 0 {
                return i32::from(x) - i32::from(y);
            }
            k += 1;
        }
    }

    fn start_slot(&mut self, s: usize) {
        let x = &mut self.slots[s];
        x.pc = x.entry;
        x.sp = STACK_SIZE;
        x.flags = 1;
        self.tasks_changed();
    }
}

enum Target {
    Label(i32),
    Slot(usize),
}

fn unsigned(x: i32, y: i32, cmp: i32) -> bool {
    let (a, b) = (x as u32, y as u32);
    match cmp {
        0 => a == b,
        1 => a != b,
        2 => a >= b,
        3 => a > b,
        4 => a <= b,
        5 => a < b,
        6 => a & b != 0,
        _ => a | b != 0,
    }
}
fn ordered<T: PartialOrd>(a: T, b: T, cmp: i32) -> bool {
    match cmp {
        0 => a == b,
        1 => a != b,
        2 => a >= b,
        3 => a > b,
        4 => a <= b,
        _ => a < b,
    }
}
fn float(x: i32, y: i32, cmp: i32) -> bool {
    ordered(f32::from_bits(x as u32), f32::from_bits(y as u32), cmp)
}

/// atoi: white space, a sign and the digits.
pub fn atoi(s: &[u8]) -> i32 {
    let s = s.trim_ascii_start();
    let (negative, digits) = match s.first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let n = digits
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .fold(0i32, |n, b| n.wrapping_mul(10).wrapping_add(i32::from(b - b'0')));
    if negative { n.wrapping_neg() } else { n }
}

pub fn register(t: &mut Table) {
    // Tasks and modules.

    // A value other than zero ends the game.
    t.on(0x0000, |vm, c, i| {
        vm.slots[c].flags = 0;
        vm.tasks_changed();
        let exit = vm.v(c, i, 0)?;
        vm.slots[c].exit = exit;
        Ok(if exit != 0 { QUIT } else { NEXT })
    });
    t.on(0x0001, |vm, c, i| load(vm, c, i, true));
    t.on(0x0002, |vm, c, i| load(vm, c, i, false));
    // Reset the stack and the named variables of a slot.
    t.on(0x0009, |vm, c, i| {
        if let Some(s) = vm.slot_of(c, i, 0)?.filter(|s| *s < SLOTS) {
            vm.slots[s].sp = STACK_SIZE;
            vm.leave_scopes(s, -1);
        }
        Ok(NEXT)
    });
    // The slot runs a label of this module. The high bit makes the label a
    // module of its own.
    t.on(0x000c, |vm, c, i| {
        let [raw, target] = vm.vs(c, i)?;
        let id = (raw & 0x7fff_ffff) as usize;
        if id > SLOTS {
            return Ok(FAIL);
        }
        let base = if raw < 0 { target } else { vm.slots[c].base };
        let s = &mut vm.slots[id];
        s.loaded = raw < 0;
        s.sp = STACK_SIZE;
        s.flags = 0;
        s.entry = target;
        s.pc = target;
        s.base = base;
        s.code_base = base;
        vm.tasks_changed();
        Ok(NEXT)
    });
    t.on(0x000d, |vm, c, i| {
        let Some(s) = vm.slot_of(c, i, 0)? else { return Ok(FAIL) };
        vm.start_slot(s);
        Ok(NEXT)
    });
    // A slot on a thread of its own. The scripts wait for its end with 0012
    // and yield meanwhile, so it runs as a task.
    t.on(0x0016, |vm, c, i| {
        vm.v(c, i, 0)?;
        let s = vm.slot_of(c, i, 1)?;
        vm.v(c, i, 2)?;
        let Some(s) = s else { return Ok(FAIL) };
        vm.start_slot(s);
        Ok(NEXT)
    });
    t.on(0x0012, |vm, c, i| {
        let Some(s) = vm.slot_of(c, i, 0)? else { return Ok(FAIL) };
        let flags = vm.slots[s].flags;
        vm.set(c, i, 1, flags)
    });
    t.on(0x000f, |vm, c, i| {
        let Some(s) = vm.slot_of(c, i, 0)? else { return Ok(FAIL) };
        vm.slots[s].flags = 0;
        vm.slots[s].loaded = false;
        vm.tasks_changed();
        Ok(NEXT)
    });
    t.on(0x001e, |vm, c, _| flag(&mut vm.slots[c], 4, true));
    t.on(0x001f, |vm, c, _| flag(&mut vm.slots[c], 4, false));
    t.on(0xd382, |vm, _, _| {
        vm.globals.insert(0x4b_3e08, 0xd382);
        Ok(NEXT)
    });
    t.on(0xaa82, |vm, _, _| {
        vm.vars.writes = true;
        vm.globals.insert(0x4b_3e0c, 0xaa82);
        Ok(NEXT)
    });
    // The native handler stores its own number, left in EAX by the dispatch.
    t.on(0x0048, |vm, _, _| {
        vm.globals.insert(0x13b_5198, 0x48);
        vm.globals.insert(0x13b_519c, 0x48);
        Ok(NEXT)
    });
    t.on(0x0034, |_, _, _| Ok(NEXT));
    t.on(0x0032, |vm, _, _| {
        vm.yield_always = false;
        Ok(NEXT)
    });
    t.on(0x0033, |vm, _, _| {
        vm.yield_always = true;
        Ok(NEXT)
    });
    t.on(0x02ee, |vm, c, i| {
        let v = match vm.v(c, i, 0)? {
            0 => vm.slots[c].flags & 4,
            1 => vm.yield_always.into(),
            _ => 0,
        };
        vm.push(c, v)?;
        Ok(NEXT)
    });
    t.on(0x02ef, |vm, c, i| {
        let saved = vm.pop(c)?;
        match vm.v(c, i, 0)? {
            0 => vm.slots[c].flags |= saved,
            1 => vm.yield_always = saved != 0,
            _ => {}
        }
        Ok(NEXT)
    });

    // Branches.

    t.on(0x01f4, |vm, c, i| vm.branch(c, i, unsigned));
    t.on(0x01fe, |vm, c, i| vm.branch(c, i, ordered));
    t.on(0x01ff, |vm, c, i| vm.branch(c, i, float));
    t.on(0x0258, |vm, c, i| {
        vm.slots[c].pc = vm.v(c, i, 0)?;
        Ok(NEXT)
    });
    t.on(0x0259, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        let to = usize::try_from(n).ok().and_then(|n| i.targets.get(n)).unwrap_or(&i.raw[0]);
        vm.slots[c].pc = vm.slots[c].base.wrapping_add(*to);
        Ok(NEXT)
    });
    t.on(0x0208, |vm, c, i| {
        vm.vars.case = vm.v(c, i, 0)?;
        Ok(NEXT)
    });
    t.on(0x0209, |vm, c, i| {
        let to = i.raw[usize::from(!i.cases.contains(&vm.vars.case))];
        vm.slots[c].pc = vm.slots[c].base.wrapping_add(to);
        Ok(NEXT)
    });
    // The counter of a loop is in the code of its 0213.
    t.on(0x0212, |vm, c, i| {
        let v = vm.v(c, i, 0)?;
        let at = vm.slots[c].base.wrapping_add(i.raw[0]).wrapping_sub(8);
        vm.mem.set32(at, v);
        Ok(NEXT)
    });
    t.on(0x0213, |vm, c, i| {
        let counter = i.address.wrapping_add(2);
        let n = vm.mem.i32(counter).wrapping_sub(1);
        vm.mem.set32(counter, n);
        if n != 0 {
            vm.slots[c].pc = vm.slots[c].base.wrapping_add(vm.mem.i32(counter + 4));
        }
        Ok(NEXT)
    });

    // Calls.

    t.on(0x0262, |vm, c, i| {
        let at = vm.v(c, i, 0)?;
        vm.enter(c, Target::Label(at))
    });
    t.on(0x0267, |vm, c, i| match vm.slot_of(c, i, 0)? {
        Some(s) => vm.enter(c, Target::Slot(s)),
        None => Ok(FAIL),
    });
    t.on(0x026c, |vm, c, _| {
        vm.slots[c].pc = vm.pop(c)?;
        vm.slots[c].base = vm.pop(c)?;
        Ok(NEXT)
    });
    // Return and drop values.
    t.on(0x026d, |vm, c, i| {
        let (pc, base) = (vm.pop(c)?, vm.pop(c)?);
        let n = vm.v(c, i, 0)?;
        let s = &mut vm.slots[c];
        s.sp = s.sp.wrapping_add(n);
        s.pc = pc;
        s.base = base;
        Ok(NEXT)
    });
    t.on(0x0283, |vm, c, i| vm.call(c, i, true));
    t.on(0x0281, |vm, c, i| vm.call(c, i, false));
    // The called code takes its arguments.
    t.on(0x0280, |vm, c, i| {
        for k in 0..i.args.len() {
            let Some(at) = vm.slots[c].frame_top.checked_sub(k + 2) else { return Ok(FAIL) };
            let v = vm.slots[c].frames[at];
            vm.set(c, i, k, v)?;
        }
        Ok(NEXT)
    });
    t.on(0x0285, |vm, c, i| {
        let s = &mut vm.slots[c];
        let count = s.frame_top.checked_sub(1).map_or(0, |k| s.frames[k]);
        s.frame_top = s.frame_top.saturating_sub(count as usize + 2);
        let result = s.frames[s.frame_top];
        let v = vm.v(c, i, 0)?;
        if result != 0 {
            vm.mem.set32(result, v);
        }
        vm.slots[c].pc = vm.pop(c)?;
        vm.slots[c].base = vm.pop(c)?;
        Ok(NEXT)
    });

    // Stack and declarations.

    t.on(0x02f8, |vm, c, i| {
        let v = vm.v(c, i, 0)?;
        vm.push(c, v)?;
        Ok(NEXT)
    });
    t.on(0x02f9, |vm, c, i| {
        let v = vm.pop(c)?;
        vm.set(c, i, 0, v)
    });
    t.on(0x0316, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        vm.slots[c].sp = vm.slots[c].sp.wrapping_sub(n);
        Ok(NEXT)
    });
    t.on(0x0317, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        vm.slots[c].sp = vm.slots[c].sp.wrapping_add(n);
        Ok(NEXT)
    });
    // A new scope, or without names the end of the innermost one.
    t.on(0x03cf, |vm, c, i| {
        if i.args.is_empty() {
            vm.leave_scopes(c, 1);
            return Ok(NEXT);
        }
        let mut scope = Scope::new();
        for o in &i.args {
            let text = o.text.clone().unwrap_or_default();
            let (name, count) = vm.declared(c, &text)?;
            scope.insert(name, (vm.allocate_named(count)?, count));
        }
        vm.vars.scopes[c].push(scope);
        Ok(NEXT)
    });
    t.on(0x03ce, |vm, c, i| {
        for o in &i.args {
            let text = o.text.clone().unwrap_or_default();
            let (name, count) = vm.declared(c, &text)?;
            if !vm.vars.globals.contains_key(&name) {
                let at = vm.allocate_named(count)?;
                vm.vars.globals.insert(name, (at, count));
            }
        }
        Ok(NEXT)
    });
    t.on(0x03d0, |vm, c, i| {
        let [slot, n] = vm.vs(c, i)?;
        if slot == -1 {
            for s in 0..SLOTS {
                vm.leave_scopes(s, n);
            }
        } else if let Ok(s) = usize::try_from(slot) {
            vm.leave_scopes(s, n);
        }
        Ok(NEXT)
    });

    // Arithmetic. The second operand takes the result.

    t.on(0x038e, |vm, c, i| {
        let v = vm.v(c, i, 0)?;
        vm.set(c, i, 1, v)
    });
    t.on(0x038f, |vm, c, i| {
        let v = vm.address(c, &i.args[0])?;
        vm.set(c, i, 1, v)
    });
    t.on(0x0391, |vm, c, i| unary(vm, c, i, |v| v.wrapping_add(1)));
    t.on(0x0392, |vm, c, i| unary(vm, c, i, |v| v.wrapping_sub(1)));
    t.on(0x0393, |vm, c, i| vm.binary(c, i, |a, b| b.wrapping_add(a)));
    t.on(0x0394, |vm, c, i| vm.binary(c, i, |a, b| b.wrapping_sub(a)));
    t.on(0x0396, |vm, c, i| vm.binary(c, i, |a, b| b & a));
    t.on(0x0397, |vm, c, i| vm.binary(c, i, |a, b| b | a));
    t.on(0x0398, |vm, c, i| vm.binary(c, i, |a, b| b ^ a));
    t.on(0x0399, |vm, c, i| unary(vm, c, i, i32::wrapping_neg));
    t.on(0x039a, |vm, c, i| vm.binary(c, i, |a, b| (b as u32 >> (a & 31)) as i32));
    t.on(0x039b, |vm, c, i| vm.binary(c, i, |a, b| b << (a & 31)));
    t.on(0x039c, |vm, c, i| vm.binary(c, i, |a, b| b.rotate_right(a as u32 & 31)));
    t.on(0x039d, |vm, c, i| vm.binary(c, i, |a, b| b.rotate_left(a as u32 & 31)));
    t.on(0x039e, |vm, c, i| vm.binary(c, i, |a, b| b.wrapping_mul(a)));
    t.on(0x039f, |vm, c, i| vm.binary(c, i, |a, b| b.wrapping_mul(a)));
    t.on(0x03a0, |vm, c, i| {
        let [d, v] = vm.vs(c, i)?;
        vm.set(c, i, 1, v.checked_div(d).unwrap_or(0))?;
        vm.set(c, i, 2, v.checked_rem(d).unwrap_or(0))
    });
    t.on(0x03a2, |vm, c, i| unary(vm, c, i, i32::wrapping_abs));
    t.on(0x03a3, |vm, c, i| {
        let v = atoi(&vm.bytes(c, i, 0)?);
        vm.set(c, i, 1, v)
    });
    t.on(0x03a4, |vm, c, i| {
        let [n, to] = vm.vs(c, i)?;
        vm.mem.write_cstr(to, n.to_string().as_bytes());
        Ok(NEXT)
    });
    // An address becomes an offset in the module.
    t.on(0x03a5, |vm, c, i| {
        let v = vm.v(c, i, 0)?.wrapping_sub(vm.slots[c].base);
        vm.set(c, i, 0, v)
    });
    // The text of an expression. Mode 1 keeps the bits of a float.
    t.on(0x03de, |vm, c, i| {
        let text = vm.text(c, i, 0)?;
        let v = vm.calculate(c, &text)?;
        let v = if i.raw[0] == 1 {
            (v as f32).to_bits() as i32
        } else {
            super::calc::to_int(v)
        };
        vm.set(c, i, 1, v)
    });
    t.on(0x03ac, |vm, c, i| {
        let n = vm.v(c, i, 0)? as u32;
        let v = if n == 0 { 0 } else { (vm.rand() as u32 % n) as i32 };
        vm.set(c, i, 1, v)
    });
    t.on(0x03ae, |vm, c, i| {
        let v = vm.v(c, i, 0)?;
        vm.vars.given = v;
        vm.vars.seed = v as u32;
        Ok(NEXT)
    });
    t.on(0x03ad, |vm, c, i| {
        let v = vm.vars.given;
        vm.set(c, i, 0, v)
    });
    t.on(0x03bd, |vm, c, i| {
        let v = vm.clock() as i32;
        vm.set(c, i, 0, v)
    });
    t.on(0x03b7, |vm, c, i| {
        let now = vm.host.local_time();
        vm.set(c, i, 0, now.year)?;
        vm.set(c, i, 1, now.month)?;
        vm.set(c, i, 2, now.day)?;
        vm.set(c, i, 3, now.weekday)
    });
    t.on(0x03b8, |vm, c, i| {
        let now = vm.host.local_time();
        vm.set(c, i, 0, now.hour)?;
        vm.set(c, i, 1, now.minute)?;
        vm.set(c, i, 2, now.second)?;
        vm.set(c, i, 3, now.millisecond)
    });

    // Memory.

    t.on(0x0302, |vm, c, i| {
        let v = vm.v(c, i, 0)?;
        vm.set(c, i, 1, vm.mem.i32(v))
    });
    t.on(0x0303, |vm, c, i| {
        let [a, v] = vm.vs(c, i)?;
        vm.mem.set32(a, v);
        Ok(NEXT)
    });
    t.on(0x0304, |vm, c, i| {
        let v = vm.v(c, i, 0)?;
        vm.set(c, i, 1, vm.mem.u8(v).into())
    });
    t.on(0x0305, |vm, c, i| {
        let [a, v] = vm.vs(c, i)?;
        vm.mem.set8(a, v as u8);
        Ok(NEXT)
    });
    t.on(0x0306, |vm, c, i| {
        let v = vm.v(c, i, 0)?;
        vm.set(c, i, 1, vm.mem.u16(v))
    });
    t.on(0x0307, |vm, c, i| {
        let [a, v] = vm.vs(c, i)?;
        vm.mem.set16(a, v);
        Ok(NEXT)
    });
    t.on(0x030d, |vm, c, i| {
        let [a, b, v] = vm.vs(c, i)?;
        vm.mem.set16(a.wrapping_add(b), v);
        Ok(NEXT)
    });
    // Counters: a divisor of at least one, then a value and the time it had.
    t.on(0x0320, |vm, c, i| {
        let [n, divisor] = vm.vs(c, i)?;
        let Some(at) = counter(n) else { return Ok(FAIL) };
        vm.globals.insert(at, divisor.max(1));
        Ok(NEXT)
    });
    t.on(0x0321, |vm, c, i| {
        let [n, value] = vm.vs(c, i)?;
        let Some(at) = counter(n) else { return Ok(FAIL) };
        let now = vm.clock() as i32;
        vm.globals.extend([(at + 1, value), (at + 2, now)]);
        Ok(NEXT)
    });
    // strncpy: the rest of the buffer becomes zero.
    t.on(0x0bd0, |vm, c, i| {
        let [dst, src, count] = vm.vs(c, i)?;
        let mut text = vm.mem.cstr(src);
        text.resize(count.clamp(0, 0x100_0000) as usize, 0);
        vm.mem.write(dst, &text);
        Ok(NEXT)
    });
    t.on(0x000a, |vm, c, i| {
        let limit = vm.v(c, i, 0)?;
        vm.limit_tasks(limit);
        Ok(NEXT)
    });
    t.on(0x03b6, |vm, c, i| {
        let v = vm.clock() as i32;
        vm.set(c, i, 0, v)
    });
    t.on(0x0308, |vm, c, i| {
        let [a, b] = vm.vs(c, i)?;
        vm.set(c, i, 2, vm.mem.i32(a.wrapping_add(b)))
    });
    t.on(0x0309, |vm, c, i| {
        let [a, b, v] = vm.vs(c, i)?;
        vm.mem.set32(a.wrapping_add(b), v);
        Ok(NEXT)
    });
    t.on(0x030a, |vm, c, i| {
        let [a, b] = vm.vs(c, i)?;
        vm.set(c, i, 2, vm.mem.u8(a.wrapping_add(b)).into())
    });
    t.on(0x030b, |vm, c, i| {
        let [a, b, v] = vm.vs(c, i)?;
        vm.mem.set8(a.wrapping_add(b), v as u8);
        Ok(NEXT)
    });
    t.on(0x02c6, |vm, c, i| {
        let [dst, src, n] = vm.vs(c, i)?;
        vm.mem.copy(dst, src, n.clamp(0, 0x400_0000));
        Ok(NEXT)
    });
    t.on(0x02c7, |vm, c, i| {
        let [dst, n, v] = vm.vs(c, i)?;
        vm.mem.fill(dst, n.clamp(0, 0x400_0000), v as u8);
        Ok(NEXT)
    });
    // What is left to compare: words, then the last bytes.
    t.on(0x02cb, |vm, c, i| {
        let [mut a, mut b, n] = vm.vs(c, i)?;
        let mut left = (n as u32 >> 2) as i32;
        while left > 0 && vm.mem.i32(a) == vm.mem.i32(b) {
            left -= 1;
            a = a.wrapping_add(4);
            b = b.wrapping_add(4);
        }
        if left == 0 {
            left = n & 3;
            while left > 0 && vm.mem.u8(a) == vm.mem.u8(b) {
                left -= 1;
                a = a.wrapping_add(1);
                b = b.wrapping_add(1);
            }
        }
        vm.set(c, i, 3, left)
    });
    // The data pointer of a slot.
    t.on(0x02e4, |vm, c, i| {
        vm.slots[c].data = vm.v(c, i, 0)?;
        Ok(NEXT)
    });
    t.on(0x02e5, |vm, c, i| {
        let at = vm.slots[c].data;
        vm.set(c, i, 0, vm.mem.i32(at))?;
        vm.slots[c].data = at.wrapping_add(4);
        Ok(NEXT)
    });
    t.on(0x02e6, |vm, c, i| {
        let at = vm.slots[c].data;
        vm.set(c, i, 0, vm.mem.u16(at))?;
        vm.slots[c].data = at.wrapping_add(2);
        Ok(NEXT)
    });
    t.on(0x02e7, |vm, c, i| {
        let at = vm.slots[c].data;
        vm.set(c, i, 0, vm.mem.u8(at).into())?;
        vm.slots[c].data = at.wrapping_add(1);
        Ok(NEXT)
    });
    t.on(0x02e9, |vm, c, i| vm.set(c, i, 0, vm.slots[c].data));
    t.on(0x02e8, |vm, c, i| {
        let v = vm.slots[c].data.wrapping_sub(vm.slots[c].base);
        vm.set(c, i, 0, v)
    });

    // Strings.

    t.on(0x02d5, |vm, c, i| {
        let at = vm.v(c, i, 0)?;
        let base = if i.args[1].relative { vm.slots[c].base } else { 0 };
        vm.set(c, i, 1, at.wrapping_sub(base))
    });
    t.on(0x02d0, |vm, c, i| {
        let at = vm.v(c, i, 0)?;
        vm.set(c, i, 1, vm.mem.length(at))
    });
    t.on(0x02d1, |vm, c, i| {
        let [dst, src] = vm.vs(c, i)?;
        vm.mem.copy(dst, src, vm.mem.length(src) + 1);
        Ok(NEXT)
    });
    t.on(0x02d3, |vm, c, i| {
        let [dst, src] = vm.vs(c, i)?;
        let end = dst.wrapping_add(vm.mem.length(dst));
        vm.mem.copy(end, src, vm.mem.length(src) + 1);
        Ok(NEXT)
    });
    t.on(0x02d4, |vm, c, i| {
        let [a, b] = vm.vs(c, i)?;
        vm.set(c, i, 2, vm.compare(a, b, false).signum())
    });
    t.on(0x02d6, |vm, c, i| {
        let [a, b] = vm.vs(c, i)?;
        vm.set(c, i, 2, vm.compare(a, b, true).signum())
    });
    // strncmp and strstr of the C runtime.
    t.on(0x0bcf, |vm, c, i| {
        let [a, b, n] = vm.vs(c, i)?;
        let mut result = 0;
        for k in 0..n as u32 {
            let k = k as i32;
            let (x, y) = (vm.mem.u8(a.wrapping_add(k)), vm.mem.u8(b.wrapping_add(k)));
            if x != y || x == 0 {
                result = i32::from(x) - i32::from(y);
                break;
            }
        }
        vm.set(c, i, 3, result)
    });
    t.on(0x0bd4, |vm, c, i| {
        let [text, part] = vm.vs(c, i)?;
        let hay = vm.mem.vec(text, vm.mem.length(text) as usize);
        let needle = vm.mem.vec(part, vm.mem.length(part) as usize);
        let found = find(&hay, &needle).map_or(0, |at| text.wrapping_add(at as i32));
        vm.set(c, i, 2, found)
    });
}

pub fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn flag(s: &mut Context, bit: i32, on: bool) -> R {
    s.flags = if on { s.flags | bit } else { s.flags & !bit };
    Ok(NEXT)
}
fn unary(vm: &mut Vm, c: usize, i: &Instruction, f: fn(i32) -> i32) -> R {
    let v = vm.v(c, i, 0)?;
    vm.set(c, i, 0, f(v))
}
fn load(vm: &mut Vm, c: usize, i: &Instruction, start: bool) -> R {
    let slot = vm.slot_of(c, i, 0)?.filter(|s| *s < SLOTS);
    let file = vm.text(c, i, 1)?;
    match slot {
        Some(s) if vm.load_module(s, &file, start) => {
            if start {
                vm.leave_scopes(s, -1);
            }
            Ok(NEXT)
        }
        _ => Err(vm.error(c, format!("module {file} did not load"))),
    }
}
