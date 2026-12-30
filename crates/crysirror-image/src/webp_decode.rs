// SPDX-License-Identifier: MPL-2.0
//! WebP allocation hints and the single-chunk lossless decode path.

use super::{ImageSurface, MAX_DECODED_BYTES, MAX_IMAGE_DIMENSION, rgba_len};
use std::io::Cursor;

// image 0.24's WebPDecoder::new decodes the first frame, including when
// Reader::into_dimensions is the caller. Only read the allocation envelope
// here. The real decoder still validates the bitstream and supplies alpha.
pub(super) fn dimensions(bytes: &[u8]) -> Option<[u32; 2]> {
    let word = |p: &[u8]| u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    let riff = bytes.get(..20)?;
    if &riff[..4] != b"RIFF" || &riff[8..12] != b"WEBP" {
        return None;
    }
    let size = word(&riff[16..]) as usize;
    let end = 20usize.checked_add(size)?;
    let total = 8usize.checked_add(word(&riff[4..]) as usize)?;
    if total > bytes.len() || end > total {
        return None;
    }
    let frame = bytes.get(20..end)?;
    match &riff[12..16] {
        b"VP8L" if size >= 5 && frame[0] == 0x2f && frame[4] >> 5 == 0 => {
            let dims = word(&frame[1..]);
            Some([1 + (dims & 0x3fff), 1 + ((dims >> 14) & 0x3fff)])
        }
        b"VP8 " if size >= 10 && frame[0] & 1 == 0 && frame[3..6] == [0x9d, 1, 0x2a] => {
            let dims = word(&frame[6..]);
            let (w, h) = (dims & 0x3fff, (dims >> 16) & 0x3fff);
            (w != 0 && h != 0).then_some([w, h])
        }
        b"VP8X" if size == 10 && frame[0] & 0xc1 == 0 && frame[1..4] == [0; 3] => {
            let dim = |p: &[u8]| 1 + u32::from_le_bytes([p[0], p[1], p[2], 0]);
            Some([dim(&frame[4..]), dim(&frame[7..])])
        }
        _ => None,
    }
}

// Simple lossless WebP can decode directly into the final RGBA surface.
// Leave extended containers, other codecs and errors to the standard reader.
pub(super) fn simple_lossless(bytes: &[u8]) -> Option<ImageSurface> {
    if bytes.get(12..16)? != b"VP8L" {
        return None;
    }
    let [width, height] = dimensions(bytes)?;
    let riff = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
    let chunk = u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize;
    if riff.checked_add(8)? != bytes.len()
        || chunk.checked_add(20 + (chunk & 1))? != bytes.len()
        || width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
    {
        return None;
    }
    let len = rgba_len(width, height).ok()?;

    // The VP8L alpha bit is only a hint. image-webp uses it to choose
    // RGB vs RGBA. Request RGBA even when an encoder cleared the hint,
    // preserving alpha and hidden colour just like the existing reader.
    // Only the private header copy changes, never the compressed pixels.
    let mut copy;
    let stream = if bytes[24] & 0x10 == 0 {
        if bytes.len() > len.max(4096) {
            return None;
        }
        copy = Vec::new();
        copy.try_reserve_exact(bytes.len()).ok()?;
        copy.extend_from_slice(bytes);
        copy[24] |= 0x10;
        copy.as_slice()
    } else {
        bytes
    };
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(stream)).ok()?;
    decoder.set_memory_limit(MAX_DECODED_BYTES);
    if decoder.dimensions() != (width, height) || decoder.output_buffer_size()? != len {
        return None;
    }
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(len).ok()?;
    rgba.resize(len, 0);
    decoder.read_image(&mut rgba).ok()?;
    Some(ImageSurface {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::dimensions;
    use crate::encoded_dimensions_hint;

    #[test]
    fn header_only_hints_match_each_coding_and_reject_truncation() {
        let cases: [(&[u8; 4], &[u8], [u32; 2]); 3] = [
            (b"VP8L", &[0x2f, 0xff, 0xff, 0xff, 0x1f], [16384, 16384]),
            (
                b"VP8 ",
                &[0x10, 0, 0, 0x9d, 1, 0x2a, 0x80, 0x87, 0x38, 0x44],
                [1920, 1080],
            ),
            (
                b"VP8X",
                &[0x10, 0, 0, 0, 0xff, 0x03, 0, 0xff, 0x01, 0],
                [1024, 512],
            ),
        ];
        for (codec, payload, size) in cases {
            let mut bytes = Vec::from(b"RIFF\0\0\0\0WEBP");
            bytes.extend_from_slice(codec);
            bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            bytes.extend_from_slice(payload);
            if bytes.len() % 2 != 0 {
                bytes.push(0);
            }
            let len = bytes.len() as u32 - 8;
            bytes[4..8].copy_from_slice(&len.to_le_bytes());
            for n in 0..bytes.len() {
                assert_eq!(dimensions(&bytes[..n]), None);
            }
            assert_eq!(encoded_dimensions_hint(&bytes), Some(size));
            bytes[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
            assert_eq!(dimensions(&bytes), None);
        }
    }

    #[test]
    fn direct_lossless_matches_rgba_including_transparent_pixels_and_unset_hint() {
        use image::ImageEncoder;
        for (width, height) in [(1u32, 1u32), (13, 9), (23, 17), (256, 3)] {
            for opaque in [true, false] {
                let pixels: Vec<u8> = (0..width * height)
                    .flat_map(|i| {
                        let n = i as u8;
                        [n, !n, n.wrapping_mul(31), if opaque { 255 } else { n }]
                    })
                    .collect();
                let mut bytes = Vec::new();
                image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
                    .write_image(&pixels, width, height, image::ColorType::Rgba8)
                    .unwrap();
                for alpha in [0, 16] {
                    bytes[24] = (bytes[24] & !16) | alpha;
                    let saved = bytes.clone();
                    let reference = image::load_from_memory(&bytes).unwrap().to_rgba8();
                    let direct = super::simple_lossless(&bytes).unwrap();
                    assert_eq!(reference.dimensions(), (direct.width, direct.height));
                    assert_eq!(reference.as_raw(), &direct.rgba);
                    assert_eq!(crate::decode_standard(&bytes).unwrap(), direct);
                    assert_eq!(bytes, saved);
                }
                for i in 0..bytes.len() {
                    assert!(super::simple_lossless(&bytes[..i]).is_none());
                }
                bytes.extend_from_slice(b"JUNK\0\0\0\0");
                let len = (bytes.len() - 8) as u32;
                bytes[4..8].copy_from_slice(&len.to_le_bytes());
                assert!(super::simple_lossless(&bytes).is_none());
            }
        }
    }

    #[test]
    fn direct_lossless_rejects_oversized_or_truncated_streams_before_decode() {
        let mut bytes = *b"RIFF\x12\0\0\0WEBPVP8L\x05\0\0\0\x2f\0\0\0\0\0";
        for (w, h) in [(1u32, 1u32), (8193, 1), (1, 8193), (4096, 4097)] {
            let size = (w - 1) | ((h - 1) << 14);
            bytes[21..25].copy_from_slice(&size.to_le_bytes());
            assert_eq!(dimensions(&bytes), Some([w, h]));
            assert!(super::simple_lossless(&bytes).is_none());
        }
    }

    #[test]
    fn lossless_hint_matches_full_decode() {
        use image::ImageEncoder;
        let mut bytes = Vec::new();
        let rgba = [8; 13 * 9 * 4];
        image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
            .write_image(&rgba, 13, 9, image::ColorType::Rgba8)
            .unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(
            dimensions(&bytes),
            Some([decoded.width(), decoded.height()])
        );
    }

    #[test]
    fn a_size_hint_does_not_make_an_incomplete_image_decodable() {
        let bytes = *b"RIFF\x12\0\0\0WEBPVP8L\x05\0\0\0\x2f\0\0\0\0\0";
        assert_eq!(encoded_dimensions_hint(&bytes), Some([1, 1]));
        assert!(super::simple_lossless(&bytes).is_none());
        assert!(crate::decode_standard(&bytes).is_err());
    }

    #[test]
    fn extended_and_lossy_images_keep_the_standard_path() {
        for alpha in [255u8, 123] {
            let mut rgba = vec![97; 9 * 7 * 4];
            for pixel in rgba.chunks_exact_mut(4) {
                pixel[3] = alpha;
            }
            let data =
                crate::encode_webp_lossy(9, 7, &rgba, crate::WebpLossyOptions::new(81.)).unwrap();
            assert!(super::simple_lossless(&data).is_none());
            assert_eq!(encoded_dimensions_hint(&data), Some([9, 7]));
            let expected = image::load_from_memory(&data).unwrap().to_rgba8();
            assert_eq!(
                crate::decode_standard(&data).unwrap().rgba,
                expected.into_raw()
            );
        }
    }
}
