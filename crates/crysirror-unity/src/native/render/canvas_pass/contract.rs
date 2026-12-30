// SPDX-License-Identifier: MPL-2.0
//! Prove which parts of an authored pass the regular canvas transform,
//! tint and texture sampling can stand in for. No shader-name inference.
use crate::shader::{ParamKind, SubProgram};
use crysirror_dxbc::{ComponentType, Shader, SigElement, Stage};
use crysirror_dxbc::decode::{Components::{self, Mask, Select, Swizzle}, Instruction, Operand, RegType::*};
use crysirror_dxbc::decode::RegType;

const RGBA: Components = Swizzle([0, 1, 2, 3]);

fn semantic(sig: &[SigElement], name: &str, mask: u8) -> Option<u32> {
    let s = sig.iter().find(|s| s.semantic.eq_ignore_ascii_case(name))?;
    (s.index == 0 && s.component == ComponentType::Float && s.stream == 0 && s.mask == mask
        && sig.iter().filter(|other| other.register == s.register).count() == 1
        && match name {
            "SV_POSITION" => s.system_value == 1,
            "SV_Target" => matches!(s.system_value, 0 | 64) && s.register == 0,
            _ => s.system_value == 0,
        }).then_some(s.register)
}

fn reg(o: &Operand, ty: RegType, id: u32, lanes: Components) -> bool {
    o.ty == ty && o.indices.len() == 1 && o.reg() == id && o.components == lanes
        && o.imm.is_empty() && !o.neg && !o.abs
}

fn pair<'a>(a: &'a Operand, b: &'a Operand, ty: RegType) -> Option<(&'a Operand, &'a Operand)> {
    if a.ty == ty { Some((a, b)) } else if b.ty == ty { Some((b, a)) } else { None }
}

fn binding(b: &SubProgram, name: &str, kind: ParamKind) -> Option<(u32, u32)> {
    let mut found = None;
    let width = match kind {
        ParamKind::Matrix { rows: 4 } => 64,
        ParamKind::Vector { dim: 4 } => 16,
        _ => return None,
    };
    for buf in &b.buffers {
        for p in buf.params.iter().filter(|p| p.name == name) {
            if found.is_some() || p.array != 0 || p.kind != kind || !matches!(p.ty, 0 | 3)
                || p.offset % 16 != 0 || p.offset.checked_add(width)? > buf.size
                || b.buffers.iter().filter(|other| other.slot == buf.slot).count() != 1
            {
                return None;
            }
            found = Some((buf.slot, p.offset / 16));
        }
    }
    found
}

fn cb(o: &Operand, (slot, base): (u32, u32), row: u32) -> bool {
    o.ty == ConstantBuffer && o.components == RGBA && !o.abs && !o.neg
        && o.indices.len() == 2 && o.reg() == slot && Some(o.indices[1].imm) == base.checked_add(row)
}

fn uv(o: &Operand, id: u32) -> bool {
    matches!(o.components, Swizzle([0, 1, _, _])) && reg(o, Input, id, o.components)
}

// Only direct, linearly interpolated float varyings and ordinary 2D
// resources. Validate indices against declarations before following dataflow.
fn split(shader: &Shader) -> Option<usize> {
    let vs = shader.program.stage == Stage::Vertex;
    let code = &shader.program.instructions;
    if code.len() > 256 || !matches!((shader.program.major, shader.program.minor), (4, 0..=1) | (5, 0)) {
        return None;
    }
    let end = code.iter().position(|i| !matches!(i.opcode, 88..=90 | 95 | 98 | 101 | 103 | 104))?;
    let mut temps = None;
    let mut cbuffers = std::collections::BTreeMap::new();
    let mut declared = Vec::new();
    for (n, i) in code.iter().enumerate() {
        if i.offsets.0 != [0; 3] || i.saturate || i.operands.iter().any(|o| {
            o.indices.iter().any(|x| x.rel.is_some())
        }) {
            return None;
        }
        if n >= end {
            if !i.extra.is_empty() || (i.controls != 0 && !(i.opcode == 13 && i.controls == 128)) {
                return None;
            }
            for o in &i.operands {
                match o.ty {
                    Temp if o.reg() < temps? && o.indices.len() == 1 => {}
                    ConstantBuffer if o.indices.len() == 2 && o.indices[1].imm < *cbuffers.get(&o.reg())? => {}
                    Input | Output | Resource | Sampler if declared.contains(&(o.ty, o.reg())) => {}
                    Immediate32 => {}
                    _ => return None,
                }
            }
            continue;
        }
        if i.opcode == 104 {
            let [count] = i.extra.as_slice() else { return None };
            if !i.operands.is_empty() || i.controls != 0 || temps.replace(*count).is_some() || *count > 32 {
                return None;
            }
            continue;
        }
        let [o] = i.operands.as_slice() else { return None };
        if declared.contains(&(o.ty, o.reg())) || o.abs || o.neg {
            return None;
        }
        match (i.opcode, i.controls, i.extra.as_slice()) {
            (89, 0, []) if o.ty == ConstantBuffer && o.indices.len() == 2 && o.components == RGBA => {
                cbuffers.insert(o.reg(), o.indices[1].imm);
            }
            (88, 3, [0x5555]) if !vs && reg(o, Resource, o.reg(), Components::Zero) => {}
            (90, 0, []) if !vs && reg(o, Sampler, o.reg(), Components::Zero) => {}
            (95, 0, []) if vs && o.ty == Input => {}
            (98, 2, []) if !vs && o.ty == Input => {}
            (101, 0, []) if o.ty == Output => {}
            (103, 0, [1]) if vs && o.ty == Output => {}
            _ => return None,
        }
        if matches!(o.ty, Input | Output) {
            let sig = if o.ty == Input { &shader.inputs } else { &shader.outputs };
            let entry = sig.iter().find(|s| s.register == o.reg())?;
            let mask = if vs && o.ty == Input && entry.semantic.eq_ignore_ascii_case("POSITION") {
                7
            } else { entry.mask };
            if !reg(o, o.ty, entry.register, Mask(mask)) || (entry.system_value == 1) != (i.opcode == 103) {
                return None;
            }
        }
        declared.push((o.ty, o.reg()));
    }
    Some(end)
}

// A point transformed by object-to-world (implicit input w=1), then
// view-projection (explicit world w). Channel accumulation order and
// temporary register numbers need not agree across compilers.
fn transform(
    ins: &[Instruction], matrix: (u32, u32), src: (RegType, u32), dest: (RegType, u32),
) -> Option<()> {
    let mut prev = None;
    let mut lanes = 0;
    for (n, i) in ins.iter().enumerate() {
        let (d, row) = if i.opcode == 0 && src.0 == Input {
            let [d, a, b] = i.operands.as_slice() else { return None };
            let (col, sum) = pair(a, b, ConstantBuffer)?;
            if !cb(col, matrix, 3) || !reg(sum, Temp, prev?, RGBA) { return None; }
            (d, 3)
        } else {
            let (d, a, b) = match (i.opcode, i.operands.as_slice()) {
                (56, [d, a, b]) if n == 0 => (d, a, b),
                (50, [d, a, b, sum]) if reg(sum, Temp, prev?, RGBA) => (d, a, b),
                _ => return None,
            };
            let (col, factor) = pair(a, b, ConstantBuffer)?;
            let lane = factor.swizzle()[0];
            if lane > (if src.0 == Input { 2 } else { 3 })
                || !reg(factor, src.0, src.1, Swizzle([lane; 4])) || !cb(col, matrix, lane.into())
            {
                return None;
            }
            (d, lane)
        };
        if n == 3 {
            if !reg(d, dest.0, dest.1, Mask(15)) { return None; }
        } else if !reg(d, Temp, d.reg(), Mask(15)) || src == (Temp, d.reg()) {
            return None; // overwriting the world point before its last read
        }
        lanes |= 1u8 << row;
        prev = Some(d.reg());
    }
    (lanes == 15).then_some(())
}

fn vertex(vs: &Shader, vb: &SubProgram) -> Option<()> {
    if vs.program.stage != Stage::Vertex || vs.inputs.len() != 3 || vs.outputs.len() != 3 {
        return None;
    }
    let pos = semantic(&vs.inputs, "POSITION", 15)?;
    let color = semantic(&vs.inputs, "COLOR", 15)?;
    let tex = semantic(&vs.inputs, "TEXCOORD", 3)?;
    let clip = semantic(&vs.outputs, "SV_POSITION", 15)?;
    let tint = semantic(&vs.outputs, "COLOR", 15)?;
    let out_uv = semantic(&vs.outputs, "TEXCOORD", 3)?;
    let model = binding(vb, "unity_ObjectToWorld", ParamKind::Matrix { rows: 4 })?;
    let vp = binding(vb, "unity_MatrixVP", ParamKind::Matrix { rows: 4 })?;
    let mul = binding(vb, "_Color", ParamKind::Vector { dim: 4 })?;
    let overlaps = |a: (u32, u32), b: (u32, u32)| {
        a.0 == b.0 && (a.1..a.1 + 4).contains(&b.1)
    };
    if overlaps(model, vp) || overlaps(vp, model) || overlaps(model, mul) || overlaps(vp, mul) {
        return None;
    }
    let body = &vs.program.instructions[split(vs)?..];
    if body.len() != 11 { return None; }
    let tmp = body[3].operands.first()?.reg();
    transform(&body[..4], model, (Input, pos), (Temp, tmp))?;
    transform(&body[4..8], vp, (Temp, tmp), (Output, clip))?;
    let [d, a, b] = body[8].operands.as_slice() else { return None };
    let (constant, vertex) = pair(a, b, ConstantBuffer)?;
    let [out, input] = body[9].operands.as_slice() else { return None };
    (body[8].opcode == 56 && reg(d, Output, tint, Mask(15)) && cb(constant, mul, 0)
        && reg(vertex, Input, color, RGBA) && body[9].opcode == 54 && uv(input, tex)
        && reg(out, Output, out_uv, Mask(3)) && body[10].opcode == 62 && body[10].operands.is_empty())
        .then_some(())
}

fn sample(i: &Instruction, tex: u32, p: &SubProgram) -> Option<(u32, bool)> {
    let [d, input, t, s] = i.operands.as_slice() else { return None };
    if i.opcode != 69 || !reg(d, Temp, d.reg(), Mask(15)) || !uv(input, tex)
        || !reg(t, Resource, t.reg(), RGBA) || !reg(s, Sampler, s.reg(), Components::Zero)
    {
        return None;
    }
    let map = p.textures.iter().find(|v| v.slot == t.reg())?;
    if map.dim != 2 || map.sampler != Some(s.reg())
        || p.textures.iter().filter(|v| v.slot == t.reg() || v.sampler == Some(s.reg())).count() != 1
        || p.samplers.iter().any(|&(_, slot)| slot == s.reg())
    {
        return None;
    }
    Some((d.reg(), map.name == "_MainTex"))
}

// Only scalar, defined register reads can affect discard. The consumer
// translates those expressions and resolves each scalar uniform value.
fn clip_prefix(code: &[Instruction], tex: u32, p: &SubProgram) -> Option<()> {
    let mut live = [0u8; 32];
    let mut clipped = false;
    for i in code {
        if i.opcode == 69 {
            let (temp, main) = sample(i, tex, p)?;
            if main { return None; }
            live[temp as usize] = 15;
            continue;
        }
        let (dst, args) = match (i.opcode, i.operands.as_slice()) {
            (13, [x]) if matches!(x.ty, Temp) && !x.neg && !x.abs => {
                clipped = true;
                (None, i.operands.as_slice())
            }
            (54, [d, _]) | (0 | 24 | 29 | 49 | 56 | 57, [d, _, _])
            | (50 | 55, [d, _, _, _]) => (Some(d), &i.operands[1..]),
            _ => return None,
        };
        for a in args {
            match (a.ty, a.components) {
                (Temp, Select(l)) if l < 4 && live[a.reg() as usize] & (1 << l) != 0 => {}
                (Immediate32, Components::One) if a.imm.len() == 1 && a.indices.is_empty() => {}
                (ConstantBuffer, Select(l)) if l < 4 => {
                    let offset = a.indices[1].imm.checked_mul(16)?.checked_add(u32::from(l) * 4)?;
                    let buf = p.buffers.iter().find(|b| b.slot == a.reg())?;
                    if offset.checked_add(4)? > buf.size
                        || p.buffers.iter().filter(|b| b.slot == a.reg()).count() != 1
                        || buf.params.iter().filter(|v| v.offset == offset).count() != 1
                        || !buf.params.iter().any(|v| v.offset == offset && v.array == 0
                        && matches!(v.ty, 0 | 3) && matches!(v.kind, ParamKind::Vector { dim: 1 }))
                    {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        if let Some(d) = dst {
            if !matches!(d.components, Mask(1 | 2 | 4 | 8)) || !reg(d, Temp, d.reg(), d.components) {
                return None;
            }
            live[d.reg() as usize] |= d.mask();
        }
    }
    clipped.then_some(())
}

/// Return the pixel UV register and the index of the main sample in
/// the original instruction stream, including its declarations.
pub(super) fn check(
    vs: &Shader, ps: &Shader, vb: &SubProgram, pb: &SubProgram,
) -> Option<(u32, usize)> {
    vertex(vs, vb)?;
    if ps.program.stage != Stage::Pixel || ps.outputs.len() != 1 || ps.inputs.len() != 3
        || pb.textures.iter().filter(|t| t.name == "_MainTex").count() != 1
    {
        return None;
    }
    if ps.inputs.iter().any(|p| !vs.outputs.iter().any(|v| {
        p.register == v.register && p.key() == v.key() && p.mask == v.mask
    })) {
        return None;
    }
    semantic(&ps.inputs, "SV_POSITION", 15)?;
    let color = semantic(&ps.inputs, "COLOR", 15)?;
    let tex = semantic(&ps.inputs, "TEXCOORD", 3)?;
    let output = semantic(&ps.outputs, "SV_Target", 15)?;
    let begin = split(ps)?;
    let code = &ps.program.instructions;
    let end = code.len().checked_sub(3)?;
    clip_prefix(code.get(begin..end)?, tex, pb)?;
    let (temp, true) = sample(&code[end], tex, pb)? else { return None };
    let [d, a, b] = code[end + 1].operands.as_slice() else { return None };
    let (src, tint) = pair(a, b, Temp)?;
    (code[end + 1].opcode == 56 && reg(d, Output, output, Mask(15))
        && reg(src, Temp, temp, RGBA) && reg(tint, Input, color, RGBA)
        && code[end + 2].opcode == 62 && code[end + 2].operands.is_empty())
        .then_some((tex, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader::{ConstantBuffer as Buffer, Param, TextureParam};
    use crysirror_dxbc::{Program, decode::Index};

    fn arg(ty: RegType, id: u32, components: Components) -> Operand {
        Operand {
            ty, indices: vec![Index { imm: id, rel: None }], components,
            imm: vec![], neg: false, abs: false,
        }
    }

    fn constant(slot: u32, row: u32, lanes: Components) -> Operand {
        let mut op = arg(ConstantBuffer, slot, lanes);
        op.indices.push(Index { imm: row, rel: None });
        op
    }

    fn inst(opcode: u32, operands: Vec<Operand>) -> Instruction {
        let controls = match opcode { 88 => 3, 98 => 2, 13 => 128, _ => 0 };
        Instruction {
            opcode, controls, operands, saturate: false, test_nonzero: opcode == 13,
            offsets: Default::default(),
            extra: match opcode { 88 => vec![0x5555], 103 => vec![1], 104 => vec![8], _ => vec![] },
        }
    }

    fn sig(name: &str, reg: u32, mask: u8) -> SigElement {
        SigElement {
            semantic: name.into(), index: 0, system_value: u32::from(name == "SV_POSITION"),
            component: ComponentType::Float, register: reg, mask, used: mask, stream: 0,
        }
    }

    // Independent fixture: unrelated register/CB numbering, reversed
    // multiplication operands and a single comparison against a scalar.
    fn fixture() -> (Shader, Shader, SubProgram, SubProgram) {
        let geometry = vec![sig("SV_POSITION", 0, 15), sig("COLOR", 5, 15), sig("TEXCOORD", 4, 3)];
        let mut v = vec![
            inst(89, vec![constant(3, 9, RGBA)]),
            inst(95, vec![arg(Input, 1, Mask(7))]),
            inst(95, vec![arg(Input, 3, Mask(15))]),
            inst(95, vec![arg(Input, 5, Mask(3))]),
            inst(103, vec![arg(Output, 0, Mask(15))]),
            inst(101, vec![arg(Output, 5, Mask(15))]),
            inst(101, vec![arg(Output, 4, Mask(3))]),
            inst(104, vec![]),
        ];
        for (ty, src, temp, start) in [(Input, 1, 7, 0), (Temp, 7, 3, 4)] {
            for lane in 0..4 {
                let factor = arg(ty, src, Swizzle([lane; 4]));
                let col = constant(3, start + u32::from(lane), RGBA);
                let dest = arg(Temp, temp, Mask(15));
                let sum = arg(Temp, temp, RGBA);
                v.push(match lane {
                    0 => inst(56, vec![dest, factor, col]),
                    3 if ty == Input => inst(0, vec![dest, col, sum]),
                    3 => inst(50, vec![arg(Output, 0, Mask(15)), col, factor, sum]),
                    _ => inst(50, vec![dest, factor, col, sum]),
                });
            }
        }
        v.push(inst(56, vec![arg(Output, 5, Mask(15)), constant(3, 8, RGBA), arg(Input, 3, RGBA)]));
        v.push(inst(54, vec![arg(Output, 4, Mask(3)), arg(Input, 5, RGBA)]));
        v.push(inst(62, vec![]));
        let vs = Shader {
            inputs: vec![sig("POSITION", 1, 15), sig("COLOR", 3, 15), sig("TEXCOORD", 5, 3)],
            outputs: geometry.clone(),
            program: Program { stage: Stage::Vertex, major: 4, minor: 0, instructions: v },
        };
        let sampler = |id| arg(Sampler, id, Components::Zero);
        let read = |id, unit, slot| inst(69, vec![
            arg(Temp, id, Mask(15)), arg(Input, 4, Swizzle([0,1,0,0])),
            arg(Resource, unit, RGBA), sampler(slot),
        ]);
        let f = vec![
            inst(89, vec![constant(2, 1, RGBA)]),
            inst(90, vec![sampler(2)]), inst(90, vec![sampler(1)]),
            inst(88, vec![arg(Resource, 7, Components::Zero)]),
            inst(88, vec![arg(Resource, 2, Components::Zero)]),
            inst(98, vec![arg(Input, 5, Mask(15))]),
            inst(98, vec![arg(Input, 4, Mask(3))]),
            inst(101, vec![arg(Output, 0, Mask(15))]),
            inst(104, vec![]),
            read(1, 7, 2),
            inst(49, vec![arg(Temp, 3, Mask(2)), arg(Temp, 1, Select(0)), constant(2, 0, Select(1))]),
            inst(13, vec![arg(Temp, 3, Select(1))]),
            read(6, 2, 1),
            inst(56, vec![arg(Output, 0, Mask(15)), arg(Input, 5, RGBA), arg(Temp, 6, RGBA)]),
            inst(62, vec![]),
        ];
        let ps = Shader {
            inputs: geometry, outputs: vec![sig("SV_Target", 0, 15)],
            program: Program { stage: Stage::Pixel, major: 4, minor: 0, instructions: f },
        };
        let param = |name: &str, offset, kind| Param {
            name: name.into(), offset, kind, ty: 0, array: 0,
        };
        let main = |slot, size, params| SubProgram {
            blob_index: 0, keywords: Default::default(), tier: 0, gpu_type: 0,
            buffers: vec![Buffer { name: "$Globals".into(), slot, size, params }],
            loose: vec![], textures: vec![], samplers: vec![], resources: vec![], stored: None,
        };
        let vb = main(3, 144, vec![
            param("unity_ObjectToWorld", 0, ParamKind::Matrix { rows: 4 }),
            param("unity_MatrixVP", 64, ParamKind::Matrix { rows: 4 }),
            param("_Color", 128, ParamKind::Vector { dim: 4 }),
        ]);
        let mut pb = main(2, 16, vec![param("_Limit", 4, ParamKind::Vector { dim: 1 })]);
        pb.textures = vec![
            TextureParam { name: "_Ramp".into(), slot: 7, sampler: Some(2), dim: 2 },
            TextureParam { name: "_MainTex".into(), slot: 2, sampler: Some(1), dim: 2 },
        ];
        (vs, ps, vb, pb)
    }

    #[test]
    fn canvas_pass_contract_checks_mvp_varyings_and_real_constant_slots() {
        let (mut vs, ps, mut vb, pb) = fixture();
        assert_eq!(check(&vs, &ps, &vb, &pb), Some((4, 12)));
        for (line, operand, replacement) in [
            (8, 1, arg(Input, 1, Swizzle([1; 4]))), // duplicate Y, no X
            (12, 0, arg(Temp, 7, Mask(15))), // overwrite the world position
            (15, 3, arg(Temp, 5, RGBA)), // broken MAD chain
            (16, 1, constant(3, 7, RGBA)),
            (17, 1, arg(Input, 5, Swizzle([1,0,0,0]))),
        ] {
            let old = std::mem::replace(&mut vs.program.instructions[line].operands[operand], replacement);
            assert_eq!(check(&vs, &ps, &vb, &pb), None);
            vs.program.instructions[line].operands[operand] = old;
        }
        vb.buffers[0].params[2].offset += 4;
        assert_eq!(check(&vs, &ps, &vb, &pb), None);
    }

    #[test]
    fn canvas_pass_contract_rejects_side_effects_and_non_passthrough_color() {
        let (vs, mut ps, vb, mut pb) = fixture();
        for (line, operand, replacement) in [
            (11, 0, arg(Temp, 3, Select(0))), // undefined comparison result
            (12, 3, arg(Sampler, 2, Components::Zero)),
            (12, 2, arg(Resource, 2, Swizzle([2,1,0,3]))),
            (13, 0, arg(Output, 0, Mask(7))),
            (13, 2, arg(Temp, 1, RGBA)),
        ] {
            let old = std::mem::replace(&mut ps.program.instructions[line].operands[operand], replacement);
            assert_eq!(check(&vs, &ps, &vb, &pb), None);
            ps.program.instructions[line].operands[operand] = old;
        }
        ps.program.instructions.insert(9, inst(31, vec![arg(Temp, 0, Select(0))]));
        assert_eq!(check(&vs, &ps, &vb, &pb), None);
        ps.program.instructions.remove(9);
        ps.program.instructions[13].operands[2].neg = true;
        assert_eq!(check(&vs, &ps, &vb, &pb), None);
        ps.program.instructions[13].operands[2].neg = false;
        assert_eq!(check(&vs, &ps, &vb, &pb), Some((4, 12)));
        ps.program.instructions.insert(14, inst(62, vec![]));
        assert_eq!(check(&vs, &ps, &vb, &pb), None);
        ps.program.instructions.remove(14);
        pb.textures[1].sampler = Some(2);
        assert_eq!(check(&vs, &ps, &vb, &pb), None);
    }
}
