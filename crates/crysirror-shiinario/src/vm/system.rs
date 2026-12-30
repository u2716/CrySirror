// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Engine version, window, message boxes, memory blocks, the registry key of
//! the installer, and a few operations that only one generation has.

use std::collections::HashMap;
use std::io::{Read, Write};

use super::files::DATA_PATH;
use super::{FAIL, Instruction, NEXT, R, Table, Vm};

#[derive(Default)]
pub struct State {
    pub registers: super::calc::Registers,
    /// What 03C2 answers: the checksum of the unchanged program.
    pub checksum: i32,
    install_mode: Option<i32>,
    class_longs: HashMap<i32, i32>,
    stopwatch: u32,
    debugger: i32,
    /// 0028 waits by task.
    sleeps: HashMap<usize, u32>,
    /// 0502 fades by task: start, first and last level.
    fades: HashMap<usize, (u32, i32, i32)>,
    /// Frame in which a task last polled the mouse or the time.
    polled: HashMap<(usize, u16), i64>,
}

/// Stands for the handle of the game window.
pub const WINDOW: i32 = 0x0001_0001;

enum Entry {
    Text(&'static str),
    Number(i32),
}

impl Vm {
    fn registry(&mut self, name: &str) -> Option<Entry> {
        if name.eq_ignore_ascii_case("datapath") {
            Some(Entry::Text(DATA_PATH))
        } else if name.eq_ignore_ascii_case("instmode") {
            Some(Entry::Number(self.install_mode()))
        } else {
            None
        }
    }

    /// The last choice of SETUP.INI whose added files are all installed.
    fn install_mode(&mut self) -> i32 {
        if let Some(n) = self.system.install_mode {
            return n;
        }
        let mut best = 0;
        if let Some(data) = self.host.read_loose("SETUP.INI") {
            let mut choices = std::collections::BTreeMap::new();
            for line in self.page.decode(&data).lines() {
                let Some((key, files)) = line.split_once('=') else { continue };
                let Some(n) = key
                    .get(..12)
                    .filter(|k| k.eq_ignore_ascii_case("InstallFiles"))
                    .and_then(|_| key[12..].trim().parse::<i32>().ok())
                else {
                    continue;
                };
                let files: Vec<String> = files
                    .split(',')
                    .map(|f| f.trim().to_ascii_lowercase())
                    .filter(|f| !f.is_empty())
                    .collect();
                choices.insert(n, files);
            }
            let mut before = std::collections::HashSet::new();
            for (n, files) in choices {
                let added: Vec<_> = files.iter().filter(|f| !before.contains(*f)).collect();
                if n > best
                    && !added.is_empty()
                    && added.iter().all(|f| self.host.loose_size(f).is_some())
                {
                    best = n;
                }
                before.extend(files);
            }
        }
        self.system.install_mode = Some(best);
        best
    }

    fn window_message(&mut self, c: usize, i: &Instruction) -> R {
        let [_, message, _, _] = self.vs(c, i)?;
        if matches!(message, 0x10 | 0x02) {
            self.quit = true;
        }
        Ok(NEXT)
    }

    /// Wait until `ms` have gone by since `start`.
    fn until(&mut self, c: usize, start: u32, ms: i32) -> R<bool> {
        if ms > 0 && self.clock().wrapping_sub(start) < ms as u32 {
            self.again(c)?;
            return Ok(false);
        }
        Ok(true)
    }
}

pub fn register(t: &mut Table) {
    t.on(0x03c0, |vm, c, i| {
        let v = vm.version;
        vm.set(c, i, 0, v)?;
        vm.set(c, i, 1, vm.global(0x48_7f24))
    });
    t.on(0x03c2, |vm, c, i| {
        let v = vm.system.checksum;
        vm.set(c, i, 0, v)
    });
    t.on(0x09f6, |vm, c, i| {
        let (w, h) = (vm.width, vm.height);
        vm.set(c, i, 0, w)?;
        vm.set(c, i, 1, h)
    });
    // GetDeviceCaps of a true colour screen.
    t.on(0x09e2, |vm, c, i| {
        let [_, index] = vm.vs(c, i)?;
        let v = match index {
            8 => 1920,
            10 => 1080,
            12 => 32,
            14 => 1,
            88 | 90 => 96,
            116 => 60,
            _ => 0,
        };
        vm.set(c, i, 2, v)
    });
    // DirectDraw, DirectSound, the movie objects and MMX are ready.
    for op in [0x06c2, 0x06a4, 0x073f, 0x0a5c] {
        t.on(op, |vm, c, i| vm.set(c, i, 0, 1));
    }
    t.on(0x06ba, |vm, c, i| vm.set_global(c, i, 0x13b_52f0));
    t.on(0x06bb, |vm, c, i| vm.set(c, i, 0, vm.global(0x13b_52f0)));
    t.on(0x07e8, |vm, c, i| {
        let v = vm.runs_in_background();
        vm.set(c, i, 0, v.into())
    });
    t.on(0x0780, |vm, c, i| {
        let (text, caption) = (vm.text(c, i, 0)?, vm.text(c, i, 1)?);
        let kind = vm.v(c, i, 2)?;
        match vm.host.message_box(&text, &caption, kind) {
            Some(button) => vm.set(c, i, 3, button),
            None => vm.again(c),
        }
    });
    t.on(0x02bc, |vm, c, i| {
        let size = vm.v(c, i, 0)?;
        let block = vm.alloc(size)?;
        vm.files.sizes.insert(block, size);
        vm.set(c, i, 1, block)
    });
    t.on(0x02bd, |vm, c, i| {
        let block = vm.v(c, i, 0)?;
        vm.free_block(block);
        Ok(NEXT)
    });
    // GlobalMemoryStatus of a machine with enough memory.
    t.on(0x02c1, |vm, c, i| {
        let v = match vm.v(c, i, 0)? {
            0 => 0x20,
            1 => 50,
            _ => i32::MAX,
        };
        vm.set(c, i, 1, v)
    });

    // The registry key of the installer.
    t.on(0x00fa, |vm, c, i| {
        let [root, _] = vm.vs(c, i)?;
        vm.globals.insert(0x48_80cc, root);
        Ok(NEXT)
    });
    t.on(0x00ff, |vm, c, i| {
        let name = vm.text(c, i, 0)?;
        let found = vm.registry(&name).is_some();
        vm.set(c, i, 1, found.into())
    });
    t.on(0x00fe, |vm, c, i| {
        let name = vm.text(c, i, 0)?;
        let to = vm.v(c, i, 1)?;
        let Some(Entry::Text(text)) = vm.registry(&name) else { return Ok(FAIL) };
        vm.mem.write_cstr(to, text.as_bytes());
        Ok(NEXT)
    });
    t.on(0x00fd, |vm, c, i| {
        let name = vm.text(c, i, 0)?;
        let Some(Entry::Number(n)) = vm.registry(&name) else { return Ok(FAIL) };
        vm.set(c, i, 1, n)
    });

    // Window.
    t.on(0x07ee, |vm, c, i| {
        let [_, index] = vm.vs(c, i)?;
        let other = if index == -26 { 0x0b } else { 0 };
        let v = vm.system.class_longs.get(&index).copied().unwrap_or(other);
        vm.set(c, i, 2, v)
    });
    t.on(0x07ef, |vm, c, i| {
        let [_, index, v] = vm.vs(c, i)?;
        vm.system.class_longs.insert(index, v);
        Ok(NEXT)
    });
    // No other copy of the game is running.
    t.on(0x07b2, |vm, c, i| {
        let [_, _] = vm.vs(c, i)?;
        vm.set(c, i, 2, 0)
    });
    t.on(0x07b3, |vm, c, i| vm.set(c, i, 0, WINDOW));
    t.on(0x07bc, Vm::window_message);
    t.on(0x07bd, Vm::window_message);
    t.on(0x07d1, |vm, _, _| vm.paint_now().map(|()| NEXT));
    // ValidateRect: the presented picture is always whole.
    t.on(0x07d2, |vm, c, i| vm.vs::<4>(c, i).map(|_| NEXT));
    t.on(0x0778, |vm, c, i| {
        let on = vm.v(c, i, 0)? != 0;
        vm.host.set_fullscreen(on);
        vm.invalidate_all();
        Ok(NEXT)
    });
    t.on(0x0776, |vm, _, _| {
        vm.host.set_fullscreen(false);
        vm.invalidate_all();
        Ok(NEXT)
    });
    // The maximise box, the input method and the movie objects are the host's.
    for op in [0x079e, 0x079f, 0x0a8d, 0x06c3] {
        t.on(op, |_, _, _| Ok(NEXT));
    }
    t.on(0x076c, |vm, c, i| vm.set_global(c, i, 0x48_8090));
    t.on(0x076d, |vm, c, i| vm.set_global(c, i, 0x48_8094));
    t.on(0x078a, |vm, c, i| vm.set_global(c, i, 0x48_8098));
    t.on(0x0794, |vm, c, i| vm.set_global(c, i, 0x48_808c));
    t.on(0x07e4, |vm, c, i| vm.set_global(c, i, 0x48_80a8));
    t.on(0x0136, |vm, c, i| vm.set_global(c, i, 0x48_80d0));
    // Starting another program is outside the player.
    t.on(0x0140, |vm, c, i| {
        let [_, _] = vm.vs(c, i)?;
        vm.host.note("the script asked to start another program");
        Ok(NEXT)
    });

    // A stopwatch.
    t.on(0x03bb, |vm, _, _| {
        vm.system.stopwatch = vm.clock();
        Ok(NEXT)
    });
    t.on(0x03bc, |vm, c, i| {
        let v = vm.clock().wrapping_sub(vm.system.stopwatch) as i32;
        vm.set(c, i, 0, v)
    });
    t.on(0x03be, |vm, c, i| {
        let ms = vm.v(c, i, 0)?;
        let start = vm.system.stopwatch;
        Ok(if vm.until(c, start, ms)? { NEXT } else { super::WAIT })
    });
    // Fade the screen from the level it has.
    t.on(0x0502, |vm, c, i| {
        let [ms, to] = vm.vs(c, i)?;
        let now = vm.clock();
        let from = vm.paint.level;
        let from = if (0..=255).contains(&from) { from } else { 255 };
        let (start, from, to) =
            *vm.system.fades.entry(c).or_insert((now, from, to.clamp(0, 255)));
        let elapsed = now.wrapping_sub(start);
        let done = ms <= 0 || elapsed >= ms as u32;
        let level = if done {
            to
        } else {
            from + (i64::from(to - from) * i64::from(elapsed) / i64::from(ms)) as i32
        };
        vm.paint.level = level;
        vm.globals.insert(0x48_80d8, level);
        vm.show_at_level(1, level);
        vm.invalidate_all();
        if !done {
            return vm.again(c);
        }
        vm.system.fades.remove(&c);
        Ok(NEXT)
    });

    // Wait like 0028 of the first versions, which later ones ignore.
    t.on(0x07bf, sleep);
    // Operands that only an attached debugger looks at. 2.34 has one
    // function for all six, which does nothing with them.
    for op in [0xfdf2, 0xfdfc, 0xfe06, 0xfe10, 0xfe12, 0xfe1b] {
        t.on(op, |vm, c, i| vm.v(c, i, 0).map(|_| NEXT));
    }
    // Three words that a debugger shares with the program. None is attached.
    t.on(0xfe2e, |vm, c, i| {
        if vm.system.debugger == 0 {
            vm.system.debugger = vm.alloc(12)?;
        }
        vm.set(c, i, 0, vm.system.debugger)
    });
    t.on(0xfe2f, |vm, _, _| {
        if vm.system.debugger != 0 {
            vm.mem.fill(vm.system.debugger, 12, 0);
        }
        Ok(NEXT)
    });

    // 2.50.
    // DirectInput is used, not GetKeyboardState.
    t.on(0x0410, |vm, c, i| vm.set(c, i, 0, 0));
    t.on(0x077a, |vm, c, i| {
        let [w, h] = vm.vs(c, i)?;
        vm.globals.insert(0xd0_9e30, w);
        vm.globals.insert(0xd0_9e34, h);
        Ok(NEXT)
    });
    // A block packed with zlib: whole size, size of the data, stream.
    t.on(0x02fd, |vm, c, i| {
        let [data, size, level] = vm.vs(c, i)?;
        if size < 0 || !(-1..=9).contains(&level) {
            return Ok(FAIL);
        }
        let level = if level < 0 { 6 } else { level as u32 };
        let mut z = flate2::write::ZlibEncoder::new(vec![0; 8], flate2::Compression::new(level));
        let packed = z.write_all(&vm.mem.vec(data, size as usize)).and_then(|()| z.finish());
        let Ok(mut out) = packed else { return Ok(FAIL) };
        let whole = out.len() as i32;
        out[..4].copy_from_slice(&whole.to_le_bytes());
        out[4..8].copy_from_slice(&size.to_le_bytes());
        let block = vm.alloc(whole.max((size + 32) / 8 + size + 256))?;
        vm.mem.write(block, &out);
        vm.set(c, i, 3, block)?;
        vm.set(c, i, 4, whole)
    });
    t.on(0x02fe, |vm, c, i| {
        let block = vm.v(c, i, 0)?;
        let (whole, size) = (vm.mem.i32(block), vm.mem.i32(block.wrapping_add(4)));
        if size < 0 || whole < 8 {
            return Ok(FAIL);
        }
        let packed = vm.mem.vec(block.wrapping_add(8), whole as usize - 8);
        let mut out = vec![0; size as usize];
        if flate2::read::ZlibDecoder::new(&packed[..]).read_exact(&mut out).is_err() {
            return Ok(FAIL);
        }
        let to = vm.alloc(size.max(1))?;
        vm.mem.write(to, &out);
        vm.set(c, i, 1, to)?;
        vm.set(c, i, 2, size)
    });
}

fn sleep(vm: &mut Vm, c: usize, i: &Instruction) -> R {
    let ms = vm.v(c, i, 0)?;
    let now = vm.clock();
    let start = *vm.system.sleeps.entry(c).or_insert(now);
    if !vm.until(c, start, ms)? {
        return Ok(super::WAIT);
    }
    vm.system.sleeps.remove(&c);
    Ok(NEXT)
}

/// Operations that work differently before 2.40.
pub fn register_early(t: &mut Table) {
    // The task waits; later versions ignore the operation.
    t.on(0x0028, sleep);
    // Menus and transitions of 2.34 poll the mouse and the time in a loop.
    // Neither changes within a frame, so a second look waits for the next.
    t.on(0x0456, |vm, c, i| vm.polled(c, i, super::input::position));
    t.on(0x0458, |vm, c, i| vm.polled(c, i, super::input::buttons));
    t.on(0x03bd, |vm, c, i| {
        vm.polled(c, i, |vm, c, i| {
            let v = vm.clock() as i32;
            vm.set(c, i, 0, v)
        })
    });
    t.on(0x03bc, |vm, c, i| {
        vm.polled(c, i, |vm, c, i| {
            let v = vm.clock().wrapping_sub(vm.system.stopwatch) as i32;
            vm.set(c, i, 0, v)
        })
    });
}

impl Vm {
    fn polled(&mut self, c: usize, i: &Instruction, f: super::Handler) -> R {
        let frame = self.frame;
        if self.system.polled.insert((c, i.op), frame) == Some(frame) {
            return self.again(c);
        }
        f(self, c, i)
    }
}
