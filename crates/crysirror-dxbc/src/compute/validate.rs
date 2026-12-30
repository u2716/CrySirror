// SPDX-License-Identifier: MPL-2.0
//! Static counterpart of the lane checks. Walk both sides of every branch,
//! including instructions a particular dispatch might never reach.
use super::*;
use std::collections::BTreeSet;

fn thread_input(ty: Reg) -> bool {
    matches!(ty, Reg::InputThreadId | Reg::InputThreadGroupId
        | Reg::InputThreadIdInGroup | Reg::InputThreadIdInGroupFlattened)
}

fn register(v: &Operand, write: bool, l: &Layout, constants: &BTreeSet<u32>) -> Result<()> {
    for i in &v.indices {
        // Layout already restricted relative indices to a single plain temp.
        if let Some(r) = &i.rel {
            ensure!((r.reg() as usize) < l.temps, "relative temporary out of range");
        }
    }
    let valid = match v.ty {
        Reg::Temp => v.indices.len() == 1 && (v.reg() as usize) < l.temps,
        Reg::IndexableTemp => {
            let array = l.arrays.get(&v.reg()).context("undeclared indexable temporary")?;
            v.indices.len() == 2
                && (v.indices[1].rel.is_some() || (v.indices[1].imm as usize) < array.len)
                && (!write || v.mask() >> array.width == 0)
        }
        Reg::Null => write,
        _ if write => false,
        Reg::Immediate32 => matches!(v.imm.len(), 1 | 4),
        Reg::ConstantBuffer => v.indices.len() == 2 && constants.contains(&v.reg()),
        Reg::ImmediateConstantBuffer => v.indices.len() == 1 && !l.immediate.is_empty(),
        ty => thread_input(ty),
    };
    ensure!(valid, "invalid compute {} {:?}", if write { "destination" } else { "source" }, v.ty);
    Ok(())
}

pub(super) fn operands(p: &Program, l: &Layout) -> Result<()> {
    let mut constants = BTreeSet::new();
    let mut samplers = BTreeMap::new();
    let mut views = BTreeMap::new();
    let mut temps = false;
    // Layout has checked all arities, control flow and declaration payloads.
    for i in &p.instructions {
        match i.opcode {
            88 | 156 => {
                let v = &i.operands[0];
                let output = i.opcode == 156;
                let buffers = if output { &l.outputs } else { &l.inputs };
                let dim = i.controls & 31;
                ensure!(v.indices.len() == 1 && (dim == 1 || !buffers.contains_key(&v.reg())),
                    "conflicting typed view");
                views.insert((output, v.reg()), (dim, i.extra[0] & 15));
            }
            89 => {
                let cb = &i.operands[0];
                ensure!(cb.indices.len() == 2 && constants.insert(cb.reg()),
                    "invalid constant buffer declaration");
            }
            90 => {
                let s = &i.operands[0];
                ensure!(s.indices.len() == 1, "invalid sampler register");
                samplers.insert(s.reg(), i.controls == 1);
            }
            95 => ensure!(thread_input(i.operands[0].ty), "invalid compute input"),
            104 => {
                ensure!(!temps && i.extra.len() == 1, "invalid temporary declaration");
                temps = true;
            }
            157..=162 => {
                ensure!(i.operands[0].indices.len() == 1, "invalid buffer register");
                if matches!(i.opcode, 158 | 162) {
                    ensure!(i.extra.len() == 1, "invalid structured declaration");
                }
            }
            _ => {}
        }
    }
    for i in &p.instructions {
        let op = i.opcode;
        let o = &i.operands;
        let resource = match op {
            53 | 88..=90 | 95 | 104..=106 | 155..=162 => continue,
            45 | 46 | 61 | 71 | 72 | 109 | 163 => Some(2),
            110 | 111 | 178..=189 => Some(1),
            164 | 166 | 168..=177 => Some(0),
            165 | 167 => Some(o.len() - 1),
            _ => None,
        };
        let sampling = matches!(op, 71 | 72 | 109);
        let destinations = match op {
            3 | 6 | 8 | 31 | 63 | 76 => 0,
            38 | 77 | 78 | 81 | 142 => 2,
            _ => 1,
        };
        for (n, v) in o.iter().enumerate() {
            if resource != Some(n) && !(sampling && n == 3) {
                register(v, n < destinations, l, &constants)?;
            }
        }
        let Some(index) = resource else { continue };
        let v = &o[index];
        ensure!(v.indices.len() == 1, "invalid view register");
        let slot = v.reg();
        if matches!(op, 165..=168) {
            let stride = access_stride(l, v, op)?;
            let offset = &o[if stride == 0 { 1 } else { 2 }];
            if offset.ty == Reg::Immediate32 && !offset.neg {
                let byte = if offset.imm.len() == 1 { offset.imm[0] }
                    else { offset.imm[offset.swizzle()[0] as usize] };
                ensure!(byte % 4 == 0 && (stride == 0 || byte < stride), "invalid buffer offset");
            }
            continue;
        }
        if matches!(op, 169..=189) {
            match v.ty {
                Reg::Uav if matches!(op, 178 | 179) => {
                    ensure!(matches!(l.outputs.get(&slot), Some(BufferView::Structured(_))),
                        "expected structured UAV counter");
                }
                Reg::ThreadGroupSharedMemory if !matches!(op, 178 | 179) => {
                    l.plan.stride(slot)?;
                }
                Reg::Uav => ensure!(l.outputs.contains_key(&slot)
                    || matches!(views.get(&(true, slot)), Some((_, 3 | 4))), "invalid atomic UAV"),
                _ => bail!("invalid atomic target"),
            }
            continue;
        }
        let output = matches!(op, 163 | 164) || (op == 61 && v.ty == Reg::Uav);
        ensure!(v.ty == if output { Reg::Uav } else { Reg::Resource }, "invalid typed view");
        let &(dim, kind) = views.get(&(output, slot)).context("undeclared typed view")?;
        let ms = matches!(dim, 4 | 9);
        let cube = matches!(dim, 6 | 10);
        match op {
            45 => ensure!(!ms && !cube, "ld requires a non-MS, non-cube view"),
            46 | 110 | 111 => {
                ensure!(ms, "expected multisampled SRV");
                ensure!(op != 111 || i.controls <= 1, "invalid sampleinfo mode");
            }
            61 => ensure!(dim != 1 && i.controls <= 2, "invalid resinfo view or mode"),
            71 | 72 | 109 => {
                let s = &o[3];
                ensure!(s.ty == Reg::Sampler && s.indices.len() == 1
                    && samplers.get(&s.reg()) == Some(&(op == 71)), "sampler mode mismatch");
                ensure!(!ms && (dim != 5 || op == 72), "unsupported sampling dimension");
                ensure!(!cube || i.offsets.0 == [0; 3], "invalid cube offsets");
                ensure!(op == 109 && !cube || matches!(kind, 1 | 5), "invalid sampling type");
                ensure!(op != 71 || v.swizzle() == [0; 4], "comparison requires red swizzle");
            }
            164 => ensure!(v.mask() == 15, "invalid typed store"),
            _ => {}
        }
    }
    Ok(())
}
