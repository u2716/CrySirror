// SPDX-License-Identifier: MPL-2.0 AND MIT
//! The SCN interpreter.
//!
//! There are 1,000 slots, each a module and a task. Every round of the main
//! loop runs each started task until it yields. Scripts use plain 32-bit
//! pointers, so variables, strings, pictures and code share one address space.

pub mod calc;
pub mod core;
pub mod draw;
pub mod edit;
pub mod effects;
pub mod events;
pub mod files;
pub mod gdi;
pub mod host;
pub mod input;
pub mod kernels;
pub mod layers;
pub mod memory;
pub mod menus;
pub mod movie;
pub mod native;
mod pixels;
mod routine;
pub mod opcodes;
pub mod page;
pub mod paint;
pub mod pictures;
pub mod printf;
pub mod sound;
pub mod sprites;
pub mod surfaces;
pub mod system;
pub mod text;

use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

pub use host::*;
use memory::Memory;
use opcodes::{Generation, Item, Opcodes};

pub const SLOTS: usize = 1000;
pub const STACK_SIZE: i32 = 1000;

/// The task goes on.
pub const NEXT: i32 = 0;
/// The game ends.
pub const QUIT: i32 = 1;
/// The operation reports a script error.
pub const FAIL: i32 = 2;
/// The task gives up the rest of its frame.
pub const WAIT: i32 = 3;

#[derive(Debug, Clone)]
pub struct Error {
    pub message: String,
    pub slot: i32,
    /// Offset in the module.
    pub address: i32,
    pub op: i32,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (slot {}, {:05X} in its module, opcode {:04X})",
            self.message, self.slot, self.address, self.op
        )
    }
}
impl std::error::Error for Error {}

pub type R<T = i32> = Result<T, Error>;
pub type Handler = fn(&mut Vm, usize, &Instruction) -> R;

pub struct Context {
    /// Base of the code being run, which changes in calls between slots.
    pub base: i32,
    pub code_base: i32,
    pub code_size: i32,
    pub entry: i32,
    pub pc: i32,
    pub current: i32,
    /// 1 running, 2 suspended, 4 set by 001E, 8 drawing its text.
    pub flags: i32,
    pub loaded: bool,
    pub sp: i32,
    pub frames: Vec<i32>,
    pub frame_top: usize,
    pub data: i32,
    pub exit: i32,
    pub text_surface: i32,
    pub text_record: i32,
}

impl Default for Context {
    fn default() -> Self {
        Self {
            base: 0,
            code_base: 0,
            code_size: 0,
            entry: 0,
            pc: 0,
            current: 0,
            flags: 0,
            loaded: false,
            sp: STACK_SIZE,
            frames: vec![0; 0x3f0],
            frame_top: 0,
            data: 0,
            exit: 0,
            text_surface: 0,
            text_record: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Operand {
    pub kind: u8,
    pub relative: bool,
    pub address_of: bool,
    pub value: i32,
    pub text: Option<Rc<str>>,
}

impl Operand {
    fn constant(&self) -> bool {
        self.kind == 4 && !self.relative && !self.address_of
    }
}

pub struct Instruction {
    pub op: u16,
    pub address: i32,
    pub length: i32,
    pub args: Vec<Operand>,
    pub raw: Vec<i32>,
    pub targets: Vec<i32>,
    pub cases: Vec<i32>,
    handler: Option<Handler>,
}

pub struct Vm {
    pub mem: Memory,
    pub host: Box<dyn Host>,
    pub slots: Vec<Context>,
    /// 247 for "2.47".
    pub version: i32,
    pub page: Page,
    pub width: i32,
    pub height: i32,
    pub bpp: i32,
    /// Engine globals that simple opcodes set, by address in the executable.
    pub globals: HashMap<i32, i32>,
    pub budget: u32,
    pub yield_always: bool,
    pub quit: bool,
    /// A drawing opcode showed a picture, so the frame is done.
    pub shown: bool,
    /// Longest sleep the scripts asked for in this frame.
    pub sleep: i32,
    pub frame: i64,
    /// Instructions that ran.
    pub steps: u64,
    /// Numbers of times that each opcode ran.
    pub counts: Vec<u64>,
    opcodes: Opcodes,
    handlers: HashMap<u16, Handler>,
    decoded: HashMap<i32, Rc<Instruction>>,
    code_top: i32,
    waited: bool,
    active: Option<usize>,
    /// Number of slots that 000A keeps running, or zero to count them.
    task_limit: usize,
    pub modules: Vec<(i32, i32, String)>,
    pub(crate) vars: core::State,
    pub(crate) files: files::State,
    pub(crate) system: system::State,
    pub(crate) events: events::State,
    pub(crate) paint: paint::State,
    pub(crate) surfaces: surfaces::State,
    pub(crate) pictures: pictures::State,
    pub(crate) input: input::State,
    pub(crate) edits: edit::State,
    pub(crate) sprites: sprites::State,
    pub(crate) text: text::State,
    pub(crate) sound: sound::State,
    pub(crate) movies: movie::State,
    pub(crate) gdi: gdi::State,
    pub(crate) menus: menus::State,
    pub(crate) effects: effects::State,
    pub(crate) native: native::State,
}

/// Registers handlers by opcode.
pub struct Table<'a>(pub(crate) &'a mut HashMap<u16, Handler>);

impl Table<'_> {
    pub fn on(&mut self, op: u16, handler: Handler) {
        self.0.insert(op, handler);
    }
    pub fn get(&self, op: u16) -> Option<Handler> {
        self.0.get(&op).copied()
    }
}

pub use page::Page;

pub fn sjis(bytes: &[u8]) -> String {
    encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes).0.into_owned()
}
pub fn to_sjis(text: &str) -> Vec<u8> {
    encoding_rs::SHIFT_JIS.encode(text).0.into_owned()
}

fn handlers(version: i32) -> HashMap<u16, Handler> {
    let mut map = HashMap::new();
    let mut t = Table(&mut map);
    core::register(&mut t);
    printf::register(&mut t);
    files::register(&mut t);
    system::register(&mut t);
    events::register(&mut t);
    surfaces::register(&mut t);
    draw::register(&mut t);
    pictures::register(&mut t);
    layers::register(&mut t);
    input::register(&mut t);
    edit::register(&mut t);
    sprites::register(&mut t);
    text::register(&mut t);
    sound::register(&mut t);
    movie::register(&mut t);
    gdi::register(&mut t);
    menus::register(&mut t);
    effects::register(&mut t);
    native::register(&mut t);
    if version < 240 {
        system::register_early(&mut t);
        sprites::register_early(&mut t);
        // Both numbers have the same function here.
        if let Some(rename) = t.get(0x012d) {
            t.on(0x012f, rename);
        }
    }
    map
}

/// Opcodes of a generation that have no handler.
pub fn missing(generation: Generation) -> Vec<u16> {
    let version = match generation {
        Generation::V234 => 234,
        Generation::V247 => 247,
        Generation::V249 => 249,
        Generation::V250 => 250,
    };
    let have = handlers(version);
    Opcodes::new(generation)
        .numbers()
        .into_iter()
        .filter(|op| !have.contains_key(op))
        .collect()
}

impl Vm {
    pub fn new(version: i32, width: i32, height: i32, host: Box<dyn Host>) -> Self {
        let mut vm = Self {
            mem: Memory::default(),
            host,
            slots: (0..=SLOTS).map(|_| Context::default()).collect(),
            version,
            page: Page::default(),
            width,
            height,
            bpp: 24,
            globals: HashMap::new(),
            budget: 100_000,
            yield_always: false,
            quit: false,
            shown: false,
            sleep: 0,
            frame: 0,
            steps: 0,
            counts: vec![0; 0x1_0000],
            opcodes: Opcodes::new(Generation::of(version)),
            handlers: handlers(version),
            decoded: HashMap::new(),
            code_top: memory::CODE,
            waited: false,
            active: None,
            task_limit: 0,
            modules: Vec::new(),
            vars: Default::default(),
            files: Default::default(),
            system: Default::default(),
            events: Default::default(),
            paint: Default::default(),
            surfaces: Default::default(),
            pictures: Default::default(),
            input: Default::default(),
            edits: Default::default(),
            sprites: Default::default(),
            text: Default::default(),
            sound: Default::default(),
            movies: Default::default(),
            gdi: Default::default(),
            menus: Default::default(),
            effects: Default::default(),
            native: Default::default(),
        };
        vm.reset_records();
        vm
    }

    pub fn error(&self, c: usize, message: impl Into<String>) -> Error {
        let s = &self.slots[c];
        Error {
            message: message.into(),
            slot: c as i32,
            address: s.current.wrapping_sub(s.base),
            op: self.mem.u16(s.current),
        }
    }

    pub fn global(&self, address: i32) -> i32 {
        self.globals.get(&address).copied().unwrap_or(0)
    }
    pub(crate) fn global_or(&self, address: i32, other: i32) -> i32 {
        self.globals.get(&address).copied().unwrap_or(other)
    }

    /// Zeroed memory of the script heap.
    pub fn alloc(&mut self, bytes: i32) -> R {
        self.mem.allocate(bytes).ok_or_else(|| Error {
            message: format!("out of script memory for {bytes} bytes"),
            slot: -1,
            address: 0,
            op: 0,
        })
    }
    pub fn alloc_copy(&mut self, data: &[u8]) -> R {
        let at = self.alloc(i32::try_from(data.len() + 1).unwrap_or(i32::MAX))?;
        self.mem.write(at, data);
        Ok(at)
    }

    // Stack.

    pub fn stack_address(&self, c: usize, index: i32) -> i32 {
        memory::STACK
            .wrapping_add(c as i32 * STACK_SIZE * 4)
            .wrapping_add(index.wrapping_mul(4))
    }
    pub fn push(&mut self, c: usize, value: i32) -> R<()> {
        if self.slots[c].sp <= 0 {
            return Err(self.error(c, "Not Enough Stack Area"));
        }
        self.slots[c].sp -= 1;
        let at = self.stack_address(c, self.slots[c].sp);
        self.mem.set32(at, value);
        Ok(())
    }
    pub fn pop(&mut self, c: usize) -> R {
        let sp = self.slots[c].sp;
        if sp >= STACK_SIZE {
            return Err(self.error(c, "Not Stack Data"));
        }
        self.slots[c].sp += 1;
        Ok(self.mem.i32(self.stack_address(c, sp)))
    }

    // Modules and tasks.

    pub fn load_module(&mut self, slot: usize, file: &str, start: bool) -> bool {
        // Another routine may come to the place of one.
        self.native.forget();
        let Some(code) = self.read_archive(file) else { return false };
        let at = self.code_top;
        self.code_top += (code.len() as i32 + 0xfff + 16) & !0xfff;
        self.mem.write(at, &code);
        self.modules.push((at, code.len() as i32, file.into()));
        self.slots[slot] = Context {
            base: at,
            code_base: at,
            entry: at,
            pc: at,
            code_size: code.len() as i32,
            loaded: true,
            flags: start.into(),
            text_surface: self.slots[slot].text_surface,
            text_record: self.slots[slot].text_record,
            data: self.slots[slot].data,
            ..Default::default()
        };
        self.active = None;
        true
    }

    /// What opcode 03C2 answers.
    pub fn set_checksum(&mut self, checksum: i32) {
        self.system.checksum = checksum;
    }
    /// Slot, place in its module and flags of the tasks that run.
    pub fn running(&self) -> Vec<(usize, i32, i32)> {
        let tasks = self.slots.iter().enumerate().filter(|(_, s)| s.flags & 1 != 0);
        tasks.map(|(n, s)| (n, s.current.wrapping_sub(s.base), s.flags)).collect()
    }
    pub fn tasks_changed(&mut self) {
        self.active = None;
    }
    pub(crate) fn limit_tasks(&mut self, limit: i32) {
        self.task_limit = limit.clamp(0, SLOTS as i32) as usize;
        self.active = None;
    }
    fn active_count(&mut self) -> usize {
        if self.task_limit != 0 {
            return self.task_limit;
        }
        if let Some(n) = self.active {
            return n;
        }
        let n = self.slots.iter().rposition(|s| s.flags & 1 != 0).map_or(0, |i| i + 1);
        self.active = Some(n);
        n
    }

    /// Run rounds until the scripts show a picture. False when the game ends.
    /// The clock stands still meanwhile, so scripts that wait for it in a loop
    /// get a limit of instructions too.
    pub fn run_frame(&mut self, rounds: u32) -> R<bool> {
        self.frame += 1;
        self.make_pages()?;
        if self.paint.window.is_empty() {
            self.invalidate_all();
        }
        self.paint_now()?;
        self.shown = false;
        self.waited = false;
        self.sleep = 0;
        self.pump_movies();
        self.step_fades();
        self.step_edits();
        let limit = self.steps + 3_000_000;
        for _ in 0..rounds {
            if self.quit || self.steps > limit {
                break;
            }
            self.text.went_on = false;
            self.run_round()?;
            self.fire_timers()?;
            self.paint_now()?;
            // 2.34 shows its pictures as it goes and takes time only where a
            // task waits, so its frame ends there.
            let done = if self.version < 240 { self.waited } else { self.shown };
            if done && !self.text.went_on {
                break;
            }
        }
        Ok(!self.quit)
    }

    fn run_round(&mut self) -> R<()> {
        let active = self.active_count();
        for i in 0..active {
            if self.quit {
                break;
            }
            let flags = self.slots[i].flags;
            if flags & 2 != 0 {
                continue;
            }
            if flags & 8 != 0 {
                self.step_text(i)?;
                continue;
            }
            if flags & 1 == 0 {
                continue;
            }
            if self.run(i)? == WAIT {
                self.waited = true;
            }
        }
        Ok(())
    }

    /// Run a task until it yields, and tell what it yielded with.
    pub(crate) fn run(&mut self, c: usize) -> R {
        let mut count = 1;
        loop {
            let at = self.slots[c].pc;
            self.slots[c].current = at;
            let ins = self.decode(c, at)?;
            self.slots[c].pc = at.wrapping_add(ins.length);
            self.counts[usize::from(ins.op)] += 1;
            self.steps += 1;
            let Some(handler) = ins.handler else {
                return Err(self.error(c, "Opcode without an implementation"));
            };
            let result = handler(self, c, &ins)?;
            if result == FAIL {
                return Err(self.error(c, "Script error"));
            }
            if result != NEXT {
                self.quit |= result == QUIT;
                return Ok(result);
            }
            let flags = self.slots[c].flags;
            if flags & 1 == 0
                || flags & 8 != 0
                || ins.op == 0x34
                || self.yield_always
                || count >= self.budget
            {
                return Ok(NEXT);
            }
            count += 1;
        }
    }

    /// Run the current instruction again in a later frame.
    pub(crate) fn again(&mut self, c: usize) -> R {
        self.slots[c].pc = self.slots[c].current;
        self.shown = true;
        Ok(WAIT)
    }

    // Decoding.

    pub fn decode(&mut self, c: usize, at: i32) -> R<Rc<Instruction>> {
        if let Some(found) = self.decoded.get(&at) {
            return Ok(found.clone());
        }
        let op = self.mem.u16(at) as u16;
        let mut p = at.wrapping_add(2);
        let Some(layout) = self.opcodes.layout(op).map(<[Item]>::to_vec) else {
            return Err(self.error(c, format!("Unknown opcode {op:04X}")));
        };
        let base = self.slots[c].base;
        let (mut args, mut raw, mut targets, mut cases) = (vec![], vec![], vec![], vec![]);
        let mut cache = true;
        for item in layout {
            match item {
                Item::Value => args.push(self.operand(c, &mut p)?),
                Item::Raw(n) => {
                    raw.push(match n {
                        1 => self.mem.u8(p).into(),
                        2 => self.mem.u16(p),
                        4 => self.mem.i32(p),
                        _ => 0,
                    });
                    p += i32::from(n);
                }
                Item::Counted => {
                    let count = self.mem.u16(p);
                    p += 2;
                    raw.push(count);
                    for _ in 0..count {
                        args.push(self.operand(c, &mut p)?);
                    }
                }
                Item::Switch => {
                    let end = self.mem.i32(p);
                    p += 4;
                    raw.push(end);
                    args.push(self.operand(c, &mut p)?);
                    while p.wrapping_sub(base) < end && targets.len() < 0x1_0000 {
                        targets.push(self.operand(c, &mut p)?.value);
                    }
                }
                Item::Case => {
                    let target = self.mem.i32(p + 4);
                    p += 8;
                    while self.mem.u8(p) != 0xff {
                        cases.push(self.operand(c, &mut p)?.value);
                    }
                    p += 1;
                    raw.extend([target, self.mem.i32(p)]);
                    p += 4;
                }
                Item::UntilEnd => {
                    while self.mem.u8(p) != 0xff {
                        args.push(self.operand(c, &mut p)?);
                    }
                    p += 1;
                }
                Item::UntilMinusOne => loop {
                    let o = self.operand(c, &mut p)?;
                    let last = o.constant() && o.value == -1;
                    args.push(o);
                    if last || args.len() >= 0x100 {
                        break;
                    }
                },
                Item::Sprite234 => {
                    for _ in 0..7 {
                        args.push(self.operand(c, &mut p)?);
                    }
                    cache = args[2].constant();
                    let flags = self.value(c, &args[2].clone())?;
                    let (alpha, tint) = (flags & 0x6000_0000 != 0, flags & 0x2000_0000 != 0);
                    raw.extend([i32::from(alpha), i32::from(tint)]);
                    for _ in 0..usize::from(alpha) + 3 * usize::from(tint) {
                        args.push(self.operand(c, &mut p)?);
                    }
                }
                Item::Glyph250 => {
                    args.push(self.operand(c, &mut p)?);
                    args.push(self.operand(c, &mut p)?);
                    cache = args[1].constant();
                    if self.value(c, &args[1].clone())? != 0 {
                        for _ in 0..3 {
                            args.push(self.operand(c, &mut p)?);
                        }
                    }
                }
            }
        }
        let ins = Rc::new(Instruction {
            op,
            address: at,
            length: p.wrapping_sub(at),
            args,
            raw,
            targets,
            cases,
            handler: self.handlers.get(&op).copied(),
        });
        if cache {
            self.decoded.insert(at, ins.clone());
        }
        Ok(ins)
    }

    fn operand(&self, c: usize, p: &mut i32) -> R<Operand> {
        let at = *p;
        let kind_byte = self.mem.u8(at);
        *p += 1;
        let address_of = kind_byte & 0x40 != 0;
        let relative = kind_byte & 0x80 != 0;
        let kind = kind_byte & 0x3f;
        let mut o = Operand { kind, relative, address_of, value: 0, text: None };
        match kind {
            4 | 5 => {
                o.value = self.mem.i32(*p);
                *p += 4;
            }
            2..=15 => {
                o.value = self.mem.u16(*p);
                *p += 2;
            }
            0x10 => {
                o.value = *p;
                *p += self.mem.length(*p) + 1;
            }
            0x11 => {
                // The "." form gives the value itself.
                if self.mem.u8(*p) == b'.' {
                    o.value = 1;
                    *p += 1;
                }
                let n = self.mem.length(*p);
                o.text = Some(self.page.decode(&self.mem.vec(*p, n as usize)).into());
                *p += n + 1;
            }
            0x12 | 0x13 => {
                let start = *p;
                while !matches!(self.mem.u8(*p), 0 | b'}') {
                    *p += 1;
                }
                o.text = Some(self.page.decode(&self.mem.vec(start, (*p - start) as usize)).into());
                // 2.34 names it up to the brace but reads on to the end.
                if self.version < 240 {
                    while self.mem.u8(*p) != 0 {
                        *p += 1;
                    }
                }
                *p += 1;
            }
            _ => {
                return Err(self.error(c, format!("Operand type {kind_byte:02X} is not known")));
            }
        }
        Ok(o)
    }

    // Operands.

    pub fn address(&mut self, c: usize, o: &Operand) -> R {
        let v = o.value;
        Ok(match o.kind & 0x3e {
            2 => memory::G.wrapping_add(v * 4),
            4 => self.slots[c].base.wrapping_add(v),
            6 => memory::S.wrapping_add(v),
            8 => self.stack_address(c, self.slots[c].sp.wrapping_add(v)),
            10 => memory::A.wrapping_add(v * 4),
            12 => self.f_address(c, v),
            14 => memory::B.wrapping_add(v * 4),
            0x12 => {
                let name = o.text.clone().unwrap_or_default();
                self.named(c, &name)?
            }
            _ => return Err(self.error(c, format!("GetVarAdr: operand type {:02X}", o.kind))),
        })
    }
    pub fn f_address(&self, c: usize, index: i32) -> i32 {
        memory::F
            .wrapping_add(c as i32 * STACK_SIZE * 4)
            .wrapping_add(index.wrapping_mul(4))
    }

    pub fn value(&mut self, c: usize, o: &Operand) -> R {
        if o.address_of {
            return self.address(c, o);
        }
        let rel = if o.relative { self.slots[c].base } else { 0 };
        Ok(match o.kind {
            4 => o.value.wrapping_add(rel),
            5 => self.mem.i32(o.value.wrapping_add(rel)),
            6 => i32::from(self.mem.u8(memory::S + o.value)).wrapping_add(rel),
            7 => {
                let at = i32::from(self.mem.u8(memory::S + o.value)).wrapping_add(rel);
                self.mem.u8(at).into()
            }
            0x10 => o.value,
            0x11 => {
                let text = o.text.clone().unwrap_or_default();
                calc::to_int(self.calculate(c, &text)?)
            }
            kind => {
                let at = self.address(c, o)?;
                let v = self.mem.i32(at).wrapping_add(rel);
                if kind & 1 == 0 { v } else { self.mem.i32(v) }
            }
        })
    }

    pub fn store(&mut self, c: usize, o: &Operand, v: i32) -> R {
        let rel = if o.relative { self.slots[c].base } else { 0 };
        match o.kind {
            // Constants take nothing.
            4 | 0x10 | 0x11 => {}
            5 => self.mem.set32(o.value.wrapping_add(rel), v),
            6 => self.mem.set8(memory::S + o.value, v as u8 & 1),
            7 => {
                let at = i32::from(self.mem.u8(memory::S + o.value)).wrapping_add(rel);
                self.mem.set8(at, v as u8 & 1);
            }
            kind => {
                let mut at = self.address(c, o)?;
                if kind & 1 != 0 {
                    at = self.mem.i32(at).wrapping_add(rel);
                }
                self.mem.set32(at, v);
            }
        }
        Ok(NEXT)
    }

    /// Value of operand `k`.
    #[inline]
    pub fn v(&mut self, c: usize, i: &Instruction, k: usize) -> R {
        match i.args.get(k) {
            Some(o) => self.value(c, o),
            None => Err(self.error(c, format!("operand {k} is absent"))),
        }
    }
    /// Values of the first N operands, in order.
    pub fn vs<const N: usize>(&mut self, c: usize, i: &Instruction) -> R<[i32; N]> {
        let mut out = [0; N];
        for (k, v) in out.iter_mut().enumerate() {
            *v = self.v(c, i, k)?;
        }
        Ok(out)
    }
    /// Store into operand `k`.
    #[inline]
    pub fn set(&mut self, c: usize, i: &Instruction, k: usize, v: i32) -> R {
        match i.args.get(k) {
            Some(o) => self.store(c, o, v),
            None => Err(self.error(c, format!("operand {k} is absent"))),
        }
    }
    /// The string that operand `k` points at, as the scripts have it.
    pub fn bytes(&mut self, c: usize, i: &Instruction, k: usize) -> R<Vec<u8>> {
        let at = self.v(c, i, k)?;
        Ok(self.mem.cstr(at))
    }
    pub fn text(&mut self, c: usize, i: &Instruction, k: usize) -> R<String> {
        {
            let bytes = self.bytes(c, i, k)?;
            Ok(self.page.decode(&bytes))
        }
    }
    pub(crate) fn set_global(&mut self, c: usize, i: &Instruction, address: i32) -> R {
        let v = self.v(c, i, 0)?;
        self.globals.insert(address, v);
        Ok(NEXT)
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod script_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers of a table written as "0010-0013 0029".
    fn listed(line: &str) -> Vec<u16> {
        let hex = |s| u16::from_str_radix(s, 16).unwrap();
        line.split_whitespace()
            .flat_map(|x| match x.split_once('-') {
                Some((a, b)) => hex(a)..=hex(b),
                None => hex(x)..=hex(x),
            })
            .collect()
    }

    /// The opcodes whose meaning no reference gives are known by number. They
    /// stop the game with an error, and no other one may be without a handler.
    #[test]
    fn only_the_listed_opcodes_have_no_handler() {
        let mut lines = include_str!("../ops/unresolved.txt").lines();
        for g in Generation::ALL {
            assert_eq!(lines.next(), Some(format!("{g:?}").as_str()));
            let gaps = missing(g);
            assert_eq!(gaps, listed(lines.next().unwrap()), "{g:?}: {gaps:04X?}");
        }
    }
}
