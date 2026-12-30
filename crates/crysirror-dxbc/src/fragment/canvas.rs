// SPDX-License-Identifier: MPL-2.0
//! Lower a validated canvas coverage predicate to GLSL ES 3.00. The caller
//! verifies the varying, bindings and the color path after the last discard.
use super::*;
use std::fmt::Write;

impl Coverage {
    /// Compile the pixel shader prefix up to and including its last discard.
    /// `end` is an exclusive instruction index, before the separate color path.
    pub fn canvas(
        pixel: &Shader,
        uv: u32,
        end: usize,
        word: impl Fn(u32, u32) -> Option<u32>,
    ) -> Option<Self> {
        let prefix = pixel.program.instructions.get(..end)?;
        if pixel.program.stage != Stage::Pixel || end > 256 || prefix.last()?.opcode != 13 {
            return None;
        }
        // Color outputs can be declared here, but no output writes are
        // allowed to escape the ordinary sequence checks.
        let code: Vec<_> = prefix.iter().filter(|op| op.opcode != 101).cloned().collect();
        let (coverage, clips) = Self::sequence(&code, uv, None, word)?;
        (clips != 0).then_some(coverage)
    }

    /// Emit statements for a highp fragment main with vUV, maskN (in
    /// samples order) and vec4 cN (in returned uniform order). Keep registers
    /// in integer space: true is 0xffffffff and even -0 tests nonzero.
    pub fn canvas_glsl(&self) -> Option<(String, Vec<[u32; 4]>)> {
        let mut text = String::new();
        let mut constants = Vec::new();
        let mut declared = [false; TEMPS];
        let mut kills = Vec::new();
        for step in &self.steps {
            if step.saturate {
                return None;
            }
            let mut read = |s| operand(s, &mut constants);
            let expr = match step.action {
                Action::Discard(s, nz) => {
                    let test = if nz { "!=" } else { "==" };
                    let i = kills.len();
                    writeln!(text, "bool cvKill{i} = ({}).x {test} 0u;", read(s)?).ok()?;
                    kills.push(format!("cvKill{i}"));
                    continue;
                }
                Action::Sample(slot, src, sw) => {
                    self.samples.get(slot)?;
                    let xy = read(src)?;
                    let sw = channels(sw)?;
                    format!("floatBitsToUint(texture(mask{slot}, uintBitsToFloat({xy}).xy).{sw})")
                }
                Action::Float(op, [a, b, c]) => {
                    let x = read(a)?;
                    match op {
                        54 => x,
                        1 => format!("({x} & {})", read(b)?),
                        55 => {
                            let y = read(b)?;
                            let z = read(c)?;
                            // GLSL ES 3.00 has no integer mix overload.
                            let bits = predicate(&format!("notEqual({x}, uvec4(0u))"));
                            format!("({z} ^ (({y} ^ {z}) & {bits}))")
                        }
                        0 | 24 | 29 | 49 | 56 | 57 => {
                            let x = format!("uintBitsToFloat({x})");
                            let y = format!("uintBitsToFloat({})", read(b)?);
                            match op {
                                0 => format!("floatBitsToUint({x} + {y})"),
                                56 => format!("floatBitsToUint({x} * {y})"),
                                24 => predicate(&format!("equal({x}, {y})")),
                                29 => predicate(&format!("greaterThanEqual({x}, {y})")),
                                49 => predicate(&format!("lessThan({x}, {y})")),
                                57 => predicate(&format!("notEqual({x}, {y})")),
                                _ => unreachable!(),
                            }
                        }
                        _ => return None,
                    }
                }
            };
            let dst = step.dst;
            if !declared[dst] {
                writeln!(text, "highp uvec4 cvR{dst} = uvec4(0u);").ok()?;
                declared[dst] = true;
            }
            if step.mask == 0 || step.mask > 15 {
                return None;
            }
            let mask = channels((0..4).filter(|&i| step.mask & (1 << i) != 0))?;
            // A single assignment reads all source lanes before writing
            // any destination lane, including swizzled self assignments.
            writeln!(text, "cvR{dst}.{mask} = ({expr}).{mask};").ok()?;
        }
        if kills.is_empty() {
            return None;
        }
        // Delay the kill so implicit texture derivatives stay in uniform
        // control flow. Each condition was captured at its original step.
        writeln!(text, "if ({}) discard;", kills.join(" || ")).ok()?;
        Some((text, constants))
    }
}

fn predicate(bools: &str) -> String {
    format!("(uvec4(0u) - uvec4({bools}))")
}

fn channels(lanes: impl IntoIterator<Item = u8>) -> Option<String> {
    lanes.into_iter().map(|i| b"xyzw".get(i as usize).copied().map(char::from)).collect()
}

fn operand(src: Source, constants: &mut Vec<Bits>) -> Option<String> {
    let (base, sw, abs, neg) = match src {
        Source::Constant(bits) => {
            if !bits.iter().all(|&v| f32::from_bits(v).is_finite()) {
                return None;
            }
            // Coverage has already resolved both literals and buffer reads.
            // Equal bits in one frame do not imply the same uniform next frame.
            // A slot per use keeps the pipeline key independent of live values.
            let i = constants.len();
            constants.push(bits);
            return Some(format!("floatBitsToUint(c{i})"));
        }
        Source::Uv(sw, abs, neg, 0) => ("floatBitsToUint(vec4(vUV, 0.0, 0.0))".to_owned(), sw, abs, neg),
        Source::Uv(..) => return None,
        Source::Temp(i, sw, abs, neg) => (format!("cvR{i}"), sw, abs, neg),
    };
    let mut v = format!("{base}.{}", channels(sw)?);
    if abs {
        v = format!("({v} & uvec4(0x7fffffffu))");
    }
    if neg {
        v = format!("({v} ^ uvec4(0x80000000u))");
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(ops: &[u32]) -> Shader {
        let bytes: Vec<_> = [0x50, ops.len() as u32 + 3]
            .into_iter()
            .chain(ops.iter().copied())
            .chain([1 << 24 | 62])
            .flat_map(u32::to_le_bytes)
            .collect();
        Shader { inputs: vec![], outputs: vec![], program: crate::decode::decode(&bytes).unwrap() }
    }

    #[test]
    fn canvas_prefix_routes_sample_swizzles_constants_and_aliased_movc() {
        let p = pixel(&[
            (3 << 24) | 101, 0x001020f2, 0, // dcl_output o0
            (9 << 24) | 69, 0x00100032, 7, 0x00101016, 2, 0x001071b6, 9, 0x00106000, 5,
            // eq r1.x, r7.x, cb4[2].z
            (8 << 24) | 24, 0x00100012, 1, 0x0010000a, 7, 0x0020802a, 4, 2,
            // add r7.y, r7.y, -abs(v2.x)
            (8 << 24), 0x00100022, 7, 0x0010001a, 7, 0x8010100a, 0xc1, 2,
            // movc r7.w, r1.x, r7.y, v2.y
            (9 << 24) | 55, 0x00100082, 7, 0x0010000a, 1, 0x0010001a, 7, 0x0010101a, 2,
            (7 << 24) | 49, 0x00100082, 2, 0x0010003a, 7, 0x4001, 0.5f32.to_bits(),
            (3 << 24) | (1 << 18) | 13, 0x0010003a, 2,
            (5 << 24) | 54, 0x001020f2, 0, 0x00101006, 2,
        ]);
        let word = |slot, offset| ((slot, offset) == (4, 10)).then_some(1f32.to_bits());
        let c = Coverage::canvas(&p, 2, 7, word).unwrap();
        assert_eq!(c.samples, [(9, 5)]);
        for (uv, alpha, expected) in [
            ([-0.25, 0.1], 1., true),
            ([0.375, 0.9], 1., false),
            ([0.375, 0.9], 0., true),
            ([0.125, 0.1], 0., false),
        ] {
            assert_eq!(c.visible(uv, |slot, xy| {
                assert_eq!(slot, 0);
                assert_eq!(xy, [uv[1], uv[0]]);
                [0., 0., 0.75, alpha]
            }), expected);
        }
        let (src, uniforms) = c.canvas_glsl().unwrap();
        assert_eq!(uniforms, [[1f32.to_bits(), 0, 0, 0], [0, 0, 0, 0.5f32.to_bits()]]);
        for fragment in [
            "texture(mask0,", ".yxxx", ".wzyx", "equal(", "0x7fffffffu", "0x80000000u",
            "notEqual(cvR1.xxxx, uvec4(0u))", "lessThan(", "cvR2.wwww", "discard;",
        ] {
            assert!(src.contains(fragment), "{src}");
        }
        assert!(Coverage::canvas(&p, 2, 6, word).is_none());
        assert!(Coverage::canvas(&p, 2, 8, word).is_none());
        assert!(Coverage::canvas(&p, 2, usize::MAX, word).is_none());
        assert!(Coverage::canvas(&p, 2, 7, |_, _| None).is_none());
        assert!(Coverage::canvas(&p, 3, 7, word).is_none());
    }

    #[test]
    fn canvas_equal_literals_and_live_lanes_do_not_relink_the_program() {
        let p = pixel(&[
            (8 << 24) | 24, 0x00100012, 0, 0x0020800a, 0, 0, 0x4001, 0,
            (3 << 24) | (1 << 18) | 13, 0x0010000a, 0,
        ]);
        let compile = |x: f32| {
            Coverage::canvas(&p, 0, 2, |_, _| Some(x.to_bits())).unwrap().canvas_glsl().unwrap()
        };
        let (zero, first) = compile(0.);
        let (changed, second) = compile(1.);
        assert_eq!(zero, changed);
        assert_eq!(first, [[0; 4]; 2]);
        assert_eq!(second, [[1f32.to_bits(), 0, 0, 0], [0; 4]]);
    }

    #[test]
    fn canvas_bit_tests_distinguish_negative_zero_and_snapshot_each_discard() {
        let p = pixel(&[
            // movc r0.x, v1.x, -0, +0; discard_nz r0.x
            (9 << 24) | 55, 0x00100012, 0, 0x0010100a, 1, 0x4001, 0x80000000, 0x4001, 0,
            (3 << 24) | (1 << 18) | 13, 0x0010000a, 0,
            // Overwrite the same lane before discard_z r0.x.
            (5 << 24) | 54, 0x00100012, 0, 0x0010101a, 1,
            (3 << 24) | 13, 0x0010000a, 0,
        ]);
        let c = Coverage::canvas(&p, 1, 4, |_, _| None).unwrap();
        for x in [0f32, -0., 1.] {
            for y in [0f32, -0., 1.] {
                assert_eq!(c.visible([x, y], |_, _| unreachable!()), x.to_bits() == 0 && y.to_bits() != 0);
            }
        }
        let (src, uniforms) = c.canvas_glsl().unwrap();
        assert_eq!(uniforms, [[0x80000000, 0, 0, 0], [0; 4]]);
        assert!(src.contains("cvKill0 = (cvR0.xxxx).x != 0u;"));
        assert!(src.contains("cvKill1 = (cvR0.xxxx).x == 0u;"));
        assert!(src.contains("if (cvKill0 || cvKill1) discard;"));
    }

    #[test]
    fn canvas_rejects_unsupported_prefix_or_unsafe_uniform() {
        let mut p = pixel(&[
            (5 << 24) | 54, 0x00100012, 0, 0x4001, f32::INFINITY.to_bits(),
            (3 << 24) | 13, 0x0010000a, 0,
        ]);
        let compile = |p: &Shader| Coverage::canvas(p, 1, 2, |_, _| None);
        assert!(compile(&p).unwrap().canvas_glsl().is_none());
        p.program.instructions[0].operands[1].imm[0] = 1f32.to_bits();
        p.program.instructions[0].opcode = 25; // exp2 accepted by CPU only
        assert!(compile(&p).unwrap().canvas_glsl().is_none());
        p.program.instructions[0].opcode = 31;
        assert!(compile(&p).is_none());
        p.program.instructions.remove(0);
        assert!(Coverage::canvas(&p, 1, 1, |_, _| None).is_none());
    }
}
