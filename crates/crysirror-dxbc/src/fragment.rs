// SPDX-License-Identifier: MPL-2.0
//! Specialize straight-line SM4/5 fragment expressions for baking in surface UV
//! space. No screen, camera, derivatives or side effects are assumed. Reject
//! the entire program when any input cannot be proven or bound.
use crate::{
    Shader, Stage,
    decode::{Operand, RegType},
};
type Bits = [u32; 4];
const TEMPS: usize = 32;

#[derive(Clone, Copy, Debug)]
enum Source {
    Constant(Bits),
    Temp(usize, [u8; 4], bool, bool),
    Uv([u8; 4], bool, bool, usize),
}

impl Source {
    #[inline]
    fn read(self, regs: &[Bits; TEMPS], uv: &[Bits; 2]) -> Bits {
        let (v, s, abs, neg) = match self {
            Self::Constant(v) => return v,
            Self::Temp(i, s, a, n) => (regs[i], s, a, n),
            Self::Uv(s, a, n, i) => (uv[i], s, a, n),
        };
        let lanes = match s {
            [0, 1, 2, 3] => v,
            [x, y, z, w] if x == y && x == z && x == w => [v[x as usize]; 4],
            _ => s.map(|k| v[k as usize]),
        };
        if !abs && !neg { return lanes; }
        lanes.map(|x| modifier(x, abs, neg))
    }
}
fn modifier(x: u32, abs: bool, neg: bool) -> u32 {
    (if abs { x & 0x7fff_ffff } else { x }) ^ ((neg as u32) << 31)
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Float(u32, [Source; 3]),
    Sample(usize, Source, [u8; 4]),
    Discard(Source, bool),
}

#[derive(Clone, Copy, Debug)]
struct Step {
    dst: usize,
    mask: u8,
    saturate: bool,
    action: Action,
}

/// Slot pairs index the caller's texture/sampler bindings. A binding may
/// be shared by samples with different coordinates or channel swizzles.
#[derive(Debug)]
pub struct Coverage {
    pub samples: Vec<(u32, u32)>,
    steps: Vec<Step>,
}

mod bake;
mod batch;
mod canvas;
mod target_rgb;
pub use target_rgb::immediate_output;
mod paired;
use paired::float_lanes;
pub use batch::BATCH;

fn direct(o: &Operand) -> bool {
    o.indices.len() == 1 && o.indices[0].rel.is_none()
}

/// A UV-dependent expression with a caller-identified RGB result.
/// The range must be self-contained; control flow and implicit inputs fail.
#[derive(Debug)]
pub struct Rgb {
    code: Coverage,
    reg: usize,
    lanes: [usize; 3],
}

impl Rgb {
    pub fn compile(
        pixel: &Shader,
        range: std::ops::Range<usize>,
        uv: u32,
        secondary: Option<u32>,
        word: impl Fn(u32, u32) -> Option<u32>,
    ) -> Option<Self> {
        if pixel.program.stage != Stage::Pixel || secondary == Some(uv) {
            return None;
        }
        let ops = pixel.program.instructions.get(range)?;
        let d = ops.last()?.operands.first()?;
        if d.ty != RegType::Temp || d.mask().count_ones() != 3 {
            return None;
        }
        let (code, clips) = Coverage::sequence(ops, uv, secondary, word)?;
        if clips != 0
            || !direct(d)
            || d.reg() as usize >= TEMPS
            || code.steps.last()?.dst != d.reg() as usize
            || code.steps.last()?.mask != d.mask()
        {
            return None;
        }
        let mut lanes = (0..4).filter(|i| d.mask() & (1 << i) != 0);
        Some(Self {
            code,
            reg: d.reg() as usize,
            lanes: [lanes.next()?, lanes.next()?, lanes.next()?],
        })
    }
    /// Recognize a packed texture supplying a scalar detail term in a
    /// UV-only, mask-controlled tint. The caller supplies the material's
    /// base texture binding. Require a later diffuse multiply-add to consume
    /// the RGB triple, with no intervening clobber or flow join.
    pub fn masked_tint(
        pixel: &Shader,
        base: u32,
        uv: u32,
        secondary: Option<u32>,
        word: impl Fn(u32, u32) -> Option<u32>,
    ) -> Option<Self> {
        let code = &pixel.program.instructions;
        let start = code.iter().position(|op| {
            op.opcode == 69
                && op
                    .operands
                    .get(2)
                    .is_some_and(|t| t.ty == RegType::Resource && t.reg() == base)
        })?;
        let mut found = None;
        for (idx, op) in code.iter().enumerate().skip(start).take(256) {
            if op.opcode != 50 || !op.saturate {
                continue;
            }
            let [dst, _, _, _] = op.operands.as_slice() else {
                continue;
            };
            if dst.ty != RegType::Temp || dst.mask().count_ones() != 3 {
                continue;
            }
            let Some(expr) = Self::compile(pixel, start..idx + 1, uv, secondary, &word) else {
                continue;
            };
            if !expr.packed_channels(base) {
                continue;
            }
            let mut consumed = false;
            for next in &code[idx + 1..] {
                if matches!(next.opcode,2..=10|18|21..=23|31|48|62|63|76) {
                    break;
                }
                if let [out, a, b, _] = next.operands.as_slice()
                    && next.opcode == 50
                    && next.saturate
                    && out.mask() == 7
                    && [(a, b), (b, a)].iter().any(|(color, scale)| {
                        let sw = scale.swizzle();
                        color.ty == RegType::Temp
                            && direct(color)
                            && !color.neg
                            && !color.abs
                            && color.reg() == dst.reg()
                            && color.swizzle()[..3]
                                .iter()
                                .map(|&l| l as usize)
                                .eq(expr.lanes)
                            && sw[0] == sw[1]
                            && sw[1] == sw[2]
                    })
                {
                    consumed = true;
                    break;
                }
                if next.operands.first().is_some_and(|v| {
                    v.ty == RegType::Temp && v.reg() == dst.reg() && v.mask() & dst.mask() != 0
                }) {
                    break;
                }
            }
            if consumed && found.replace(expr).is_some() {
                return None;
            }
        }
        found
    }

    // Track per-lane texture provenance through the compiled expression.
    // Require the final multiply to use a mask and the addend to use
    // only a dot product of base-map channels, replicated across RGB.
    fn packed_channels(&self, base: u32) -> bool {
        const BASE: u8 = 1;
        const MASK: u8 = 2;
        const DOT: u8 = 4;
        let mut deps = [[0u8; 4]; TEMPS];
        for (idx, step) in self.code.steps.iter().enumerate() {
            let sources = |s: Source| match s {
                Source::Temp(i, sw, _, _) => sw.map(|k| deps[i][k as usize]),
                _ => [0; 4],
            };
            let result = match step.action {
                Action::Discard(..) => return false,
                Action::Sample(i, coord, _) => {
                    if sources(coord)[..2] != [0, 0] {
                        return false;
                    }
                    [if self.samples()[i].0 == base {
                        BASE
                    } else {
                        MASK
                    }; 4]
                }
                Action::Float(op, args) => {
                    let [a, b, c] = args.map(sources);
                    if idx + 1 == self.code.steps.len() {
                        let Source::Temp(_, sw, _, _) = args[2] else {
                            return false;
                        };
                        return op == 50
                            && self.lanes.iter().all(|&i| {
                                a[i] | b[i] == MASK
                                    && c[i] == BASE | DOT
                                    && sw[i] == sw[self.lanes[0]]
                            });
                    }
                    if matches!(op, 15..=17) {
                        let n = (op - 13) as usize;
                        let d = (0..n).fold(0, |v, i| v | a[i] | b[i]);
                        [d | if d == BASE { DOT } else { 0 }; 4]
                    } else {
                        std::array::from_fn(|i| a[i] | b[i] | c[i])
                    }
                }
            };
            for (i, d) in result.into_iter().enumerate() {
                if step.mask & (1 << i) != 0 {
                    deps[step.dst][i] = d;
                }
            }
        }
        false
    }

    pub fn uses_secondary_uv(&self) -> bool {
        let secondary = |s: &Source| matches!(s, Source::Uv(_, _, _, 1));
        self.code.steps.iter().any(|step| match &step.action {
            Action::Float(_, args) => args.iter().any(secondary),
            Action::Sample(_, s, _) | Action::Discard(s, _) => secondary(s),
        })
    }
    pub fn samples(&self) -> &[(u32, u32)] {
        &self.code.samples
    }
    pub fn eval(
        &self,
        uv: [f32; 2],
        secondary: [f32; 2],
        sample: impl FnMut(usize, [f32; 2]) -> [f32; 4],
    ) -> [f32; 3] {
        let mut regs = [[0; 4]; TEMPS];
        self.code.run(&mut regs, [uv, secondary], sample);
        self.lanes.map(|i| f32::from_bits(regs[self.reg][i]))
    }
}

impl Coverage {
    /// 'uv' is the interpolator proved to carry UV0 by the vertex stage.
    /// Read constants as individual words so padding and unused lanes need
    /// no invented values. Uninitialized temp reads are rejected as well.
    pub fn compile(
        pixel: &Shader,
        uv: u32,
        word: impl Fn(u32, u32) -> Option<u32>,
    ) -> Option<Self> {
        let code = &pixel.program.instructions;
        if pixel.program.stage != Stage::Pixel || code.len() > 256 || code.last()?.opcode != 62 {
            return None;
        }
        let (compiled, clips) = Self::sequence(&code[..code.len() - 1], uv, None, word)?;
        (clips != 0).then_some(compiled)
    }

    fn sequence(
        code: &[crate::decode::Instruction],
        uv: u32,
        secondary: Option<u32>,
        word: impl Fn(u32, u32) -> Option<u32>,
    ) -> Option<(Self, usize)> {
        if code.len() > 256 {
            return None;
        }
        let mut samples = Vec::new();
        let mut steps = Vec::new();
        let mut written = [0u8; TEMPS];
        let mut clips = 0;
        for ins in code {
            let o = &ins.operands;
            if ins.offsets.0 != [0; 3] || o.iter().flat_map(|v| &v.indices).any(|i| i.rel.is_some())
            {
                return None;
            }
            let arg = |v: &Operand, mask: u8| -> Option<Source> {
                let s = v.swizzle();
                let reads = (0..4)
                    .filter(|&j| mask & (1 << j) != 0)
                    .fold(0u8, |a, j| a | (1 << s[j]));
                match v.ty {
                    RegType::Temp
                        if direct(v) && (*written.get(v.reg() as usize)? & reads) == reads =>
                    {
                        return Some(Source::Temp(v.reg() as usize, s, v.abs, v.neg));
                    }
                    RegType::Input
                        if direct(v)
                            && (v.reg() == uv || Some(v.reg()) == secondary)
                            && reads & !3 == 0 =>
                    {
                        return Some(Source::Uv(s, v.abs, v.neg, usize::from(v.reg() != uv)));
                    }
                    RegType::Immediate32 | RegType::ConstantBuffer => {}
                    _ => return None,
                }
                let mut lanes = [0; 4];
                for j in 0..4 {
                    if mask & (1 << j) == 0 {
                        continue;
                    }
                    let k = s[j] as usize;
                    let value = if v.ty == RegType::Immediate32 {
                        *v.imm.get(if v.imm.len() == 1 { 0 } else { k })?
                    } else {
                        let [slot, index] = v.indices.as_slice() else {
                            return None;
                        };
                        word(slot.imm, index.imm.checked_mul(4)?.checked_add(k as u32)?)?
                    };
                    lanes[j] = modifier(value, v.abs, v.neg);
                }
                Some(Source::Constant(lanes))
            };
            match ins.opcode {
                88..=90 | 98 | 104 | 106 => continue,
                77 => {
                    let [sin, cos, x] = o.as_slice() else { return None };
                    let mask = |d: &Operand| if d.ty == RegType::Null { 0 } else { d.mask() };
                    let src = arg(x, mask(sin) | mask(cos))?;
                    paired::lower(code, &mut steps, &mut written, [sin, cos], src, ins.saturate)?;
                    continue;
                }
                1 if ins.saturate || o.iter().any(|v| v.abs || v.neg) => return None,
                13 if o.len() == 1 => {
                    clips += 1;
                    steps.push(Step {
                        dst: 0,
                        mask: 0,
                        saturate: false,
                        action: Action::Discard(arg(&o[0], 1)?, ins.test_nonzero),
                    });
                    continue;
                }
                _ => {}
            }
            let dest = o.first()?;
            if dest.ty != RegType::Temp || !direct(dest) {
                return None;
            }
            let dst = dest.reg() as usize;
            let mask = dest.mask();
            let action = if ins.opcode == 69 {
                let [_, coord, t, s] = o.as_slice() else {
                    return None;
                };
                if t.ty != RegType::Resource || s.ty != RegType::Sampler || !direct(t) || !direct(s)
                {
                    return None;
                }
                let pair = (t.reg(), s.reg());
                let index = samples.iter().position(|p| *p == pair).unwrap_or_else(|| {
                    samples.push(pair);
                    samples.len() - 1
                });
                Action::Sample(index, arg(coord, 3)?, t.swizzle())
            } else {
                let n = match ins.opcode {
                    25..=28 | 47 | 54 | 64..=68 | 75 | 129 | 130 => 1,
                    0 | 1 | 14..=17 | 24 | 29 | 49 | 51 | 52 | 56 | 57 => 2,
                    50 | 55 => 3,
                    _ => return None,
                };
                if n + 1 != o.len() {
                    return None;
                }
                let read = match ins.opcode {
                    15 => 3,
                    16 => 7,
                    17 => 15,
                    _ => mask,
                };
                let mut a = [Source::Constant([0; 4]); 3];
                for (dst, src) in a.iter_mut().zip(&o[1..]) {
                    *dst = arg(src, read)?
                }
                Action::Float(ins.opcode, a)
            };
            *written.get_mut(dst)? |= mask;
            steps.push(Step {
                dst,
                mask,
                saturate: ins.saturate,
                action,
            });
        }
        Some((Self { samples, steps }, clips))
    }

    /// Execute all conditional discards. The callback receives a binding
    /// index and the computed sample coordinates, in shader UV convention.
    pub fn visible(&self, uv: [f32; 2], sample: impl FnMut(usize, [f32; 2]) -> [f32; 4]) -> bool {
        self.run(&mut [[0; 4]; TEMPS], [uv, [0.; 2]], sample)
    }
    fn run(
        &self,
        regs: &mut [Bits; TEMPS],
        uv: [[f32; 2]; 2],
        mut sample: impl FnMut(usize, [f32; 2]) -> [f32; 4],
    ) -> bool {
        let uv = &uv.map(|uv| [uv[0].to_bits(), uv[1].to_bits(), 0, 0]);
        for step in &self.steps {
            let value = match step.action {
                Action::Discard(x, nz) => {
                    if (x.read(regs, uv)[0] != 0) == nz {
                        return false;
                    }
                    continue;
                }
                Action::Float(op, [a, b, c]) => bake::arithmetic(
                    op,
                    step.saturate,
                    a.read(regs, uv),
                    b.read(regs, uv),
                    c.read(regs, uv),
                ),
                Action::Sample(slot, src, sw) => {
                    let xy = src.read(regs, uv);
                    let tex = sample(slot, [f32::from_bits(xy[0]), f32::from_bits(xy[1])]);
                    sw.map(|i| {
                        let x = tex[i as usize];
                        (if step.saturate { x.max(0.).min(1.) } else { x }).to_bits()
                    })
                }
            };
            for (j, lane) in value.into_iter().enumerate() {
                if step.mask & (1 << j) != 0 {
                    regs[step.dst][j] = lane
                }
            }
        }
        true
    }

    pub fn uses_uv_math(&self) -> bool {
        self.steps.iter().any(|s| match s.action {
            Action::Float(_, args) => args.iter().any(|x| matches!(x, Source::Uv(..))),
            Action::Discard(Source::Uv(..), _) => true,
            _ => false,
        })
    }
}

/// Link the vertex TEXCOORD0.xy to its interpolated pixel register. A vertex
/// shader may initialize the whole output before writing the actual varying.
pub fn uv0_register(vertex: &Shader, pixel: &Shader) -> Option<u32> {
    uv_register(vertex, pixel, 0)
}

pub fn uv_register(vertex: &Shader, pixel: &Shader, index: u32) -> Option<u32> {
    if vertex.program.stage != Stage::Vertex || pixel.program.stage != Stage::Pixel {
        return None;
    }
    let input = vertex.inputs.iter().find(|s| {
        s.semantic.eq_ignore_ascii_case("TEXCOORD") && s.index == index && s.mask & 3 == 3
    })?;
    let mut result = None;
    for v in &vertex.outputs {
        if v.mask & 3 != 3 || !v.semantic.eq_ignore_ascii_case("TEXCOORD") {
            continue;
        }
        let Some(p) = pixel.inputs.iter().find(|p| {
            p.semantic.eq_ignore_ascii_case(&v.semantic)
                && p.index == v.index
                && p.mask & 3 == 3
                && p.used & 3 != 0
        }) else {
            continue;
        };
        let mut live = false;
        let code = &vertex.program.instructions;
        // Some vertex programs end in an if/else which zeroes every
        // output, including clip position, on the culled path. Only
        // follow the other arm if the entire first arm is zero stores.
        let mut begin = 0;
        let mut end = code.len();
        if let Some(branch) = code.iter().position(|op| op.opcode == 31) {
            let split = code.iter().position(|op| op.opcode == 18)?;
            let arm = code.get(branch + 1..split)?;
            let position = vertex.outputs.iter().find(|s| s.system_value == 1)?;
            if code.get(code.len().checked_sub(2)?)?.opcode != 21
                || code.last()?.opcode != 62
                || !arm.iter().all(|op| {
                    matches!(op.operands.as_slice(),[d,s] if
                    op.opcode==54 && d.ty==RegType::Output && direct(d)
                    && d.mask()!=0 && s.ty==RegType::Immediate32
                    && !s.neg && !s.imm.is_empty() && s.imm.iter().all(|&x|x==0))
                })
                || !arm.iter().any(|op| {
                    op.operands[0].reg() == position.register && op.operands[0].mask() == 15
                })
            {
                return None;
            }
            begin = split + 1;
            end = code.len() - 2;
        }
        for i in code.get(begin..end)? {
            match i.opcode {
                101..=103 => continue,
                4 | 5 | 18 | 21..=23 | 31 | 48 | 63 | 76 => return None,
                _ => {}
            }
            let Some(d) = i.operands.first() else {
                continue;
            };
            if d.ty != RegType::Output || d.reg() != v.register || d.mask() & 3 == 0 {
                continue;
            }
            let s = i.operands.get(1)?;
            live = i.opcode == 54
                && !i.saturate
                && direct(d)
                && d.mask() & 3 == 3
                && s.ty == RegType::Input
                && direct(s)
                && s.reg() == input.register
                && !s.neg
                && !s.abs
                && s.swizzle()[..2] == [0, 1];
        }
        if live && result.replace(p.register).is_some() {
            return None;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode;
    fn pixel(ops: &[u32]) -> Shader {
        let mut code = vec![0x50, ops.len() as u32 + 3];
        code.extend(ops);
        code.push((1 << 24) | 62);
        let bytes = code
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        Shader {
            inputs: vec![],
            outputs: vec![],
            program: decode::decode(&bytes).unwrap(),
        }
    }

    #[test]
    fn output_literal_requires_one_unconditional_write_to_the_requested_lane() {
        let alpha = [(5 << 24) | 54, 0x00102082, 5, 0x4001, 0.375f32.to_bits()];
        let rgb = [(5 << 24) | 54, 0x00102072, 5, 0x00100e46, 7];
        let read = |ops: &[u32]| immediate_output(&pixel(ops), 5, 3);
        assert_eq!(read(&[rgb, alpha].concat()), Some(0.375));
        assert_eq!(immediate_output(&pixel(&alpha), 2, 3), None);
        assert_eq!(read(&[alpha, alpha].concat()), None);
        assert_eq!(read(&[alpha, [(5 << 24) | 54, 0x00102082, 5, 0x00100e46, 7]].concat()), None);
        let mut branch = vec![(3 << 24) | 31, 0x0010000a, 0];
        branch.extend(alpha);
        branch.push((1 << 24) | 21);
        assert_eq!(read(&branch), None);
        branch.push(1 << 24 | 62);
        branch.extend(alpha);
        assert_eq!(read(&branch[9..]), None);
        assert_eq!(read(&[(8 << 24) | 54, 0x001020f2, 5, 0x4002, 0, 0, 0, 0.75f32.to_bits()]), Some(0.75));
    }

    #[test]
    fn paired_trig_keeps_aliased_source_across_masks_in_all_evaluators() {
        // mov r0.x, v2.x; sincos r0.x, r0.y, r0.x; and r0.z, r0.x, 0x7fffffff
        let p = pixel(&[
            (5 << 24) | 54, 0x00100012, 0, 0x00101006, 2,
            (7 << 24) | 77, 0x00100012, 0, 0x00100022, 0, 0x00100006, 0,
            (7 << 24) | 1, 0x00100042, 0, 0x00100006, 0, 0x00004001, 0x7fff_ffff,
            (5 << 24) | 54, 0x00102072, 0, 0x00100e46, 0,
        ]);
        let expr = Rgb::target(&p, 0, 2, None, |_, _| None).unwrap();
        let inputs = std::array::from_fn(|i| [i as f32 / 3. - 2., 0.]);
        for program in [&expr, &expr.specialize(|_| None)] {
            let all = program.eval_batch(&inputs, &[[0.; 2]; BATCH], |_, _| unreachable!());
            for (uv, actual) in inputs.into_iter().zip(all) {
                let (s, c) = uv[0].sin_cos();
                let expected = [s, c, s.abs()];
                assert_eq!(actual, expected);
                assert_eq!(program.eval(uv, [0.; 2], |_, _| unreachable!()), expected);
            }
        }
    }

    #[test]
    fn paired_trig_allows_null_dead_outputs_and_folds_constant_subnormals() {
        let p = pixel(&[
            (6 << 24) | 77, 0x0000d000, 0x00100072, 1, 0x00004001, 0x80000001,
            (5 << 24) | 54, 0x00102072, 0, 0x00100e46, 1,
        ]);
        let e = Rgb::target(&p, 0, 2, None, |_, _| None).unwrap().specialize(|_| None);
        assert_eq!(e.eval([0.; 2], [0.; 2], |_, _| unreachable!()), [1.; 3]);
    }

    #[test]
    fn target_rgb_follows_only_live_lanes_and_rejects_missing_inputs() {
        // sample r7.xyz, v2.xy, t9.wzyx, s5
        // mul r7.xyz, r7.xyz, cb4[2].xyz
        // mov r7.w, v1.w   (unrelated screen data)
        // mov o0, r7.zxyw
        let mut p = pixel(&[
            (9 << 24) | 69, 0x00100072, 7, 0x00101046, 2, 0x001071b6, 9, 0x00106000, 5,
            (8 << 24) | 56, 0x00100072, 7, 0x00100e46, 7, 0x00208e46, 4, 2,
            (5 << 24) | 54, 0x00100082, 7, 0x00101ff6, 1,
            (5 << 24) | 54, 0x001020f2, 0, 0x00100d26, 7,
        ]);
        let get = |s,w| (s == 4 && (8..11).contains(&w)).then(|| ((w-7) as f32).to_bits());
        let expr = Rgb::target(&p,0,2,None,get).unwrap();
        assert_eq!(expr.samples(), &[(9,5)]);
        assert_eq!(expr.eval([0.25,0.5],[0.;2],|_, xy| [1.,xy[0],xy[1],0.75]),[0.75,0.75,1.]);
        assert!(Rgb::target(&p,0,2,None,|_,_|None).is_none());
        assert!(Rgb::target(&p,1,2,None,get).is_none());
        let ops = &mut p.program.instructions;
        let mut conditional = ops[2].clone();
        conditional.opcode = 31;
        conditional.operands.remove(0);
        let mut end = conditional.clone();
        end.opcode = 21;
        end.operands.clear();
        ops.insert(2,conditional);
        ops.insert(4,end);
        assert!(Rgb::target(&p,0,2,None,get).is_some());
        p.program.instructions[3].operands[0].components = decode::Components::Mask(2);
        assert!(Rgb::target(&p,0,2,None,get).is_none());
        p.program.instructions.remove(4);
        p.program.instructions.remove(2);
        assert!(Rgb::target(&p,0,2,None,get).is_none());
    }

    #[test]
    fn direct_texture_factor_needs_identity_coordinates_and_full_rgb() {
        let mut shader = pixel(&[
            (9 << 24) | 69, 0x00100072, 7, 0x00101046, 2, 0x00107e46, 9, 0x00106000, 5,
            (8 << 24) | 56, 0x00100072, 7, 0x00100e46, 7, 0x00208e46, 4, 2,
            (5 << 24) | 54, 0x001020f2, 0, 0x00100e46, 7,
        ]);
        let factor = |p: &Shader| Rgb::target(p,0,2,None,|_,i| Some((i as f32 / 16.).to_bits()))
            .and_then(|x| x.texture_factor());
        assert_eq!(factor(&shader),Some([0.5,0.5625,0.625]));
        shader.program.instructions[1].saturate = true;
        assert_eq!(factor(&shader),None);
        shader.program.instructions[1].saturate = false;
        shader.program.instructions[0].operands[1].components=decode::Components::Swizzle([1,0,0,0]);
        assert_eq!(factor(&shader),None);
    }

    #[test]
    fn arbitrary_registers_swizzles_and_discard_polarity() {
        // sample r7.y, v2.xy, t9.wzyx, s5; lt r2.w, r7.y, cb4[2].z; discard_nz r2.w
        let mut p = pixel(&[
            (9 << 24) | 69,
            0x00100022,
            7,
            0x00101046,
            2,
            0x001071b6,
            9,
            0x00106000,
            5,
            (8 << 24) | 49,
            0x00100082,
            2,
            0x0010001a,
            7,
            0x0020802a,
            4,
            2,
            (3 << 24) | (1 << 18) | 13,
            0x0010003a,
            2,
        ]);
        let bind = |s, w| ((s, w) == (4, 10)).then_some(0.25f32.to_bits());
        let c = Coverage::compile(&p, 2, bind).unwrap();
        assert_eq!(c.samples, [(9, 5)]);
        let sample = |i, uv: [f32; 2]| {
            assert_eq!(i, 0);
            [0., 1., uv[1], 1.]
        };
        assert!(c.visible([0.2, 0.25], sample));
        assert!(!c.visible([0.2, 0.24], sample));
        assert!(Coverage::compile(&p, 1, bind).is_none());
        assert!(Coverage::compile(&p, 2, |_, _| None).is_none());
        p.program.instructions[2].test_nonzero = false;
        let c = Coverage::compile(&p, 2, bind).unwrap();
        assert!(!c.visible([0.2, 0.25], sample));
        assert!(c.visible([0.2, 0.24], sample));
    }

    #[test]
    fn rgb_expression_routes_secondary_uv_and_packed_channels() {
        // sample r7.xyw, v6.xy, t9.wzyx, s5
        let p = pixel(&[
            (9 << 24) | 69,
            0x001000b2,
            7,
            0x00101046,
            6,
            0x001071b6,
            9,
            0x00106000,
            5,
        ]);
        let bind = |_, _| None;
        assert!(Rgb::compile(&p, 0..1, 4, None, bind).is_none());
        assert!(Rgb::compile(&p, 0..2, 4, Some(6), bind).is_none());
        let expr = Rgb::compile(&p, 0..1, 4, Some(6), bind).unwrap();
        assert_eq!(expr.samples(), &[(9, 5)]);
        assert_eq!(
            expr.eval([0., 0.], [0.75, 0.5], |_, coord| [
                coord[0], 1., coord[1], 0.25
            ]),
            [0.25, 0.5, 0.75]
        );
    }

    #[test]
    fn float_equality_is_not_greater_equal_and_unknown_ops_fail_closed() {
        let mut p = pixel(&[
            (7 << 24) | 24,
            0x00100012,
            0,
            0x0010100a,
            1,
            0x00004001,
            0,
            (3 << 24) | (1 << 18) | 13,
            0x0010000a,
            0,
        ]);
        let compile = |p: &Shader| Coverage::compile(p, 1, |_, _| None);
        let c = compile(&p).unwrap();
        assert!(c.uses_uv_math());
        for x in [0., -0., 1., -1., f32::NAN] {
            assert_eq!(c.visible([x, 0.], |_, _| unreachable!()), x != 0.);
        }
        p.program.instructions[0].opcode = 31;
        assert!(compile(&p).is_none());
        p.program.instructions.remove(0);
        assert!(compile(&p).is_none());
    }
}
