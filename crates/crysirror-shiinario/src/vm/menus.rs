// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Operations that 2.49 added: the window menu, screen size, sorting and
//! small helpers. The window has no menu bar here, so menus are handles whose
//! items are never chosen.

use super::files::Place;
use super::{FAIL, NEXT, R, SLOTS, Table, Vm};

#[derive(Default)]
pub struct State {
    next: i32,
}

/// GetSystemMetrics for a screen of 1920 x 1080.
fn metric(index: i32) -> i32 {
    match index {
        0 | 16 => 1920,
        1 => 1080,
        17 => 1080 - 23,
        4 => 23,
        5 | 6 => 1,
        7 | 8 => 3,
        15 => 20,
        32 | 33 => 4,
        _ => 0,
    }
}

impl Vm {
    fn swap(&mut self, a: i32, b: i32, width: i32) {
        let (x, y) = (self.mem.vec(a, width as usize), self.mem.vec(b, width as usize));
        self.mem.write(a, &y);
        self.mem.write(b, &x);
    }

    /// Run the slot that compares two elements. Its "end" is the answer and
    /// does not end the game.
    fn call_compare(&mut self, slot: usize, a: i32, b: i32) -> R {
        if self.slots[slot].code_base == 0 || self.slots[slot].sp < 2 {
            return Ok(1);
        }
        self.push(slot, b)?;
        self.push(slot, a)?;
        let quit = self.quit;
        let result = self.run_slot(slot)?;
        self.quit = quit;
        self.slots[slot].sp += 2;
        Ok(result)
    }

    /// qsort of Visual C++ 6, whose order of equal elements the scripts see.
    fn sort(&mut self, first: i32, count: i32, width: i32, slot: usize) -> R<()> {
        if count < 2 || width <= 0 || i64::from(count) * i64::from(width) > 0x1000_0000 {
            return Ok(());
        }
        let mut ranges = vec![(first, first + (count - 1) * width)];
        while let Some((lo, hi)) = ranges.pop() {
            let size = (hi - lo) / width + 1;
            if size <= 8 {
                let mut top = hi;
                while top > lo {
                    let mut max = lo;
                    let mut p = lo + width;
                    while p <= top {
                        if self.call_compare(slot, p, max)? > 0 {
                            max = p;
                        }
                        p += width;
                    }
                    if max != top {
                        self.swap(max, top, width);
                    }
                    top -= width;
                }
                continue;
            }
            self.swap(lo + size / 2 * width, lo, width);
            let (mut up, mut down) = (lo, hi + width);
            loop {
                loop {
                    up += width;
                    if up > hi || self.call_compare(slot, up, lo)? > 0 {
                        break;
                    }
                }
                loop {
                    down -= width;
                    if down <= lo || self.call_compare(slot, down, lo)? < 0 {
                        break;
                    }
                }
                if up > down {
                    break;
                }
                if up != down {
                    self.swap(up, down, width);
                }
            }
            if down != lo {
                self.swap(lo, down, width);
            }
            // The smaller part is sorted first.
            let (left, right) = ((lo, down - width), (up, hi));
            let parts =
                if down - 1 - lo >= hi - up { [left, right] } else { [right, left] };
            ranges.extend(parts.into_iter().filter(|(a, b)| a < b));
        }
        Ok(())
    }
}

/// Operations that only take their operands.
fn ignore(vm: &mut Vm, c: usize, i: &super::Instruction) -> R {
    for k in 0..i.args.len() {
        vm.v(c, i, k)?;
    }
    Ok(NEXT)
}

pub fn register(t: &mut Table) {
    // Whether Direct3D 9 is there. The picture is made without it.
    t.on(0x06cc, |vm, c, i| vm.set(c, i, 0, 1));
    t.on(0x07e5, |vm, _, _| {
        vm.set_background(true);
        Ok(NEXT)
    });
    t.on(0x07e6, |vm, _, _| {
        vm.set_background(false);
        Ok(NEXT)
    });
    // The size of the screen. Bit 31 of the flags keeps the surfaces.
    t.on(0x0a00, |vm, c, i| {
        let [w, h, flags] = vm.vs(c, i)?;
        if (w, h) == (vm.width, vm.height) {
            return Ok(NEXT);
        }
        if !(1..=8192).contains(&w) || !(1..=8192).contains(&h) {
            return Ok(FAIL);
        }
        vm.resize(w, h, flags >= 0)?;
        Ok(NEXT)
    });
    t.on(0x09dd, |vm, c, i| {
        let index = vm.v(c, i, 0)?;
        vm.set(c, i, 1, metric(index))
    });
    t.on(0x0898, |vm, c, i| {
        vm.menus.next += 1;
        vm.set(c, i, 0, 0x51_0000 + vm.menus.next)
    });
    for op in [0x08ac, 0x08c0, 0x08e8, 0x08f2, 0x08fc] {
        t.on(op, ignore);
    }
    // The menu item that started the task.
    t.on(0x0014, |vm, c, i| vm.set(c, i, 0, 0));

    t.on(0x030c, |vm, c, i| {
        let [a, b] = vm.vs(c, i)?;
        vm.set(c, i, 2, vm.mem.u16(a.wrapping_add(b)))
    });
    t.on(0x0395, |vm, c, i| {
        let v = !vm.v(c, i, 0)?;
        vm.set(c, i, 0, v)
    });
    // strchr
    t.on(0x0bcc, |vm, c, i| {
        let [s, ch] = vm.vs(c, i)?;
        let n = vm.mem.length(s);
        let found = (s..=s + n).find(|p| vm.mem.u8(*p) == ch as u8).unwrap_or(0);
        vm.set(c, i, 2, found)
    });
    // Rename a save file, unless the new name is taken.
    t.on(0x012d, |vm, c, i| {
        let mut folder = vm.text(c, i, 0)?;
        let (from, to) = (vm.text(c, i, 1)?, vm.text(c, i, 2)?);
        if !folder.is_empty() && !folder.ends_with(['\\', '/']) {
            folder.push('\\');
        }
        if vm.vars.writes
            && let Some(Place::Save(from)) = vm.place(&format!("{folder}{from}"))
            && let Some(Place::Save(to)) = vm.place(&format!("{folder}{to}"))
            && let Some(data) = vm.host.read_save(&from)
            && vm.host.read_save(&to).is_none()
            && vm.host.write_save(&to, &data)
        {
            vm.host.delete_save(&from);
        }
        Ok(NEXT)
    });
    t.on(0x0294, |vm, c, i| {
        let [first, count, width, slot] = vm.vs(c, i)?;
        match usize::try_from(slot) {
            Ok(slot) if slot < SLOTS => vm.sort(first, count, width, slot)?,
            _ => return Ok(FAIL),
        }
        Ok(NEXT)
    });
}
