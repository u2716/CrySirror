// SPDX-License-Identifier: MPL-2.0
use super::*;

#[test]
fn scalar_conversions_return_integer_values_and_honor_mxcsr() {
    for jit in [false, true] {
        // movq xmm0, rcx / ldmxcsr [rdx] / mov rax, -1 / cvtss2si eax, xmm0
        // stmxcsr [rdx] / ret. Nonzero upper bits must not survive an EAX write.
        let mut code = vec![
            0x66, 0x48, 0x0f, 0x6e, 0xc1, 0x0f, 0xae, 0x12, 0x48, 0xc7, 0xc0, 0xff, 0xff, 0xff,
            0xff, 0xf3, 0x0f, 0x2d, 0xc0, 0x0f, 0xae, 0x1a, 0xc3,
        ];
        let (mut m, at) = machine(jit, &code);
        let flags = m.alloc(16).unwrap();
        for (mode, x, expect, status) in [
            (0, 2.0f32, 2, 0),
            (0, -2.0, -2, 0),
            (0, 2.5, 2, 32),
            (0, -3.5, -4, 32),
            (1, -2.1, -3, 32),
            (2, 2.1, 3, 32),
            (3, -2.9, -2, 32),
            (0, f32::INFINITY, i32::MIN, 1),
            (0, f32::NAN, i32::MIN, 1),
            (0, 2147483648., i32::MIN, 1),
            (0, -2147483648., i32::MIN, 0),
            (2, f32::from_bits(1), 1, 32),
        ] {
            let control = 0x1f80 | (mode << 13);
            m.w32(flags, control).unwrap();
            assert_eq!(
                m.call(at, &[x.to_bits() as u64, flags]).unwrap(),
                expect as u32 as u64,
                "jit={jit} x={x} rc={mode}"
            );
            assert_eq!(m.r32(flags).unwrap(), control | status);
        }
        code[15] = 0xf2;
        code.insert(16, 0x48);
        let (mut m, at) = machine(jit, &code);
        let flags = m.alloc(16).unwrap();
        for (x, y) in [
            (2.5f64, 2i64),
            (-5.5, -6),
            (4294967296., 4294967296),
            (f64::NAN, i64::MIN),
        ] {
            m.w32(flags, 0x1f80).unwrap();
            assert_eq!(m.call(at, &[x.to_bits(), flags]).unwrap() as i64, y);
        }
    }
}

#[test]
fn packed_conversion_uses_original_lanes_and_combines_flags() {
    for jit in [false, true] {
        for (prefix, opcode, expect) in [
            (0x66, 0x5b, [2, -4, i32::MIN, 8]),
            (0xf3, 0x5b, [2, -3, i32::MIN, 7]),
        ] {
            // cvt[t]ps2dq xmm0,[rcx] / movups [rdx],xmm0 / stmxcsr [r8]
            let (mut m, at) = machine(
                jit,
                &[
                    prefix, 0x0f, opcode, 0x01, 0x0f, 0x11, 0x02, 0x41, 0x0f, 0xae, 0x18, 0xc3,
                ],
            );
            let p = m.alloc(48).unwrap();
            for (i, x) in [2.5f32, -3.75, f32::INFINITY, 7.75].into_iter().enumerate() {
                m.w32(p + 4 * i as u64, x.to_bits()).unwrap();
            }
            m.call(at, &[p, p + 16, p + 32]).unwrap();
            for (i, y) in expect.into_iter().enumerate() {
                assert_eq!(m.r32(p + 16 + 4 * i as u64).unwrap() as i32, y);
            }
            assert_eq!(m.r32(p + 32).unwrap(), 0x1fa1);
        }
        // cvtpd2dq xmm0,xmm0 clears the high half and honors ties-to-even.
        let (mut m, at) = machine(
            jit,
            &[
                0x0f, 0x10, 0x01, 0xf2, 0x0f, 0xe6, 0xc0, 0x0f, 0x11, 0x01, 0xc3,
            ],
        );
        let p = m.alloc(16).unwrap();
        m.w64(p, (-3.5f64).to_bits()).unwrap();
        m.w64(p + 8, 6.5f64.to_bits()).unwrap();
        m.call(at, &[p]).unwrap();
        assert_eq!(m.r32(p).unwrap() as i32, -4);
        assert_eq!(m.r32(p + 4).unwrap(), 6);
        assert_eq!(m.r64(p + 8).unwrap(), 0);
    }
}
