// SPDX-License-Identifier: MPL-2.0
use crate::decode_standard;

fn put(dds: &mut [u8], at: usize, value: u32) {
    dds[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn dx10(width: u32, height: u32, format: u32, pixels: &[u8]) -> Vec<u8> {
    let mut dds = vec![0; 148];
    dds[..4].copy_from_slice(b"DDS ");
    dds[84..88].copy_from_slice(b"DX10");
    for (offset, value) in [
        (4, 124),
        (8, 0x1007),
        (12, height),
        (16, width),
        (76, 32),
        (80, 4),
        (108, 0x1000),
        (128, format),
        (132, 3),
        (140, 1),
    ] {
        put(&mut dds, offset, value);
    }
    dds.extend_from_slice(pixels);
    dds
}

#[test]
fn dx10_unorm_and_srgb_preserve_color_and_alpha_except_unused_x() {
    for (formats, expected) in [
        ([28, 29], [9, 17, 33, 0, 5, 19, 55, 129]),
        ([87, 91], [33, 17, 9, 0, 55, 19, 5, 129]),
        ([88, 93], [33, 17, 9, 255, 55, 19, 5, 255]),
    ] {
        for format in formats {
            let dds = dx10(2, 1, format, &[9, 17, 33, 0, 5, 19, 55, 129]);
            let image = decode_standard(&dds).unwrap();
            assert_eq!((image.width, image.height), (2, 1));
            assert_eq!(image.rgba, expected, "DXGI {format}");
        }
    }
}

#[test]
fn dx10_padded_rows_skip_padding_and_lower_mips() {
    let mut dds = dx10(
        1,
        2,
        87,
        &[3, 2, 1, 4, 90, 91, 92, 93, 7, 6, 5, 8, 94, 95, 96, 97],
    );
    put(&mut dds, 8, 0x2100f);
    put(&mut dds, 20, 8);
    put(&mut dds, 28, 2);
    put(&mut dds, 108, 0x401008);
    dds.extend([101, 102, 103, 104]);
    assert_eq!(
        decode_standard(&dds).unwrap().rgba,
        [1, 2, 3, 4, 5, 6, 7, 8]
    );
    assert!(decode_standard(&dds[..148 + 15]).is_err());
}

#[test]
fn dx10_rejects_truncation_bad_format_and_non_2d_resources() {
    let dds = dx10(1, 1, 28, &[1, 2, 3, 4]);
    for len in 128..dds.len() {
        assert!(decode_standard(&dds[..len]).is_err(), "length {len}");
    }
    for (offset, value) in [
        (80, 0),
        (128, 27), // typeless
        (128, 30), // UINT
        (132, 2),  // texture1D
        (132, 4),  // texture3D
        (136, 4),  // cube
        (140, 0),
        (140, 2),
        (144, 5),
        (112, 0x200),
        (112, 0x400),
        (112, 0x200000),
        (24, 2),
        (8, 0x801007), // DDSD_DEPTH
    ] {
        let mut invalid = dds.clone();
        put(&mut invalid, offset, value);
        assert!(decode_standard(&invalid).is_err(), "{offset} = {value}");
    }
}

#[test]
fn dx10_rejects_bad_pitch_mip_count_and_oversized_dimensions() {
    for pitch in [0, 3, 261, u32::MAX] {
        let mut dds = dx10(1, 1, 28, &[0; 264]);
        put(&mut dds, 8, 0x100f);
        put(&mut dds, 20, pitch);
        assert!(decode_standard(&dds).is_err(), "pitch {pitch}");
    }
    for levels in [0, 2, u32::MAX] {
        let mut dds = dx10(1, 1, 28, &[0; 4]);
        put(&mut dds, 8, 0x21007);
        put(&mut dds, 28, levels);
        assert!(decode_standard(&dds).is_err(), "levels {levels}");
    }
    for (w, h) in [(0, 1), (1, 0), (8193, 1), (u32::MAX, u32::MAX)] {
        assert!(decode_standard(&dx10(w, h, 28, &[])).is_err());
    }
    let error = decode_standard(&dx10(4096, 4097, 28, &[])).unwrap_err();
    assert!(error.to_string().contains("64 MiB"));
}
