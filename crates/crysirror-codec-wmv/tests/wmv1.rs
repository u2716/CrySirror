// SPDX-License-Identifier: MPL-2.0
//! `wmv1.packets` holds a synthetic 88 x 56 clip made with FFmpeg's test
//! sources and its wmv1 encoder: each packet follows its 32-bit length. A cut
//! without a key frame puts intra blocks into a predicted picture.

#[test]
fn pictures_match_the_reference_decoder() {
    let mut data = include_bytes!("fixtures/wmv1.packets").as_slice();
    let mut decoder = wmv_decoder::Wmv1Decoder::new(88, 56);
    let (mut count, mut hash) = (0, 0xcbf2_9ce4_8422_2325u64);
    while let Some((size, rest)) = data.split_first_chunk() {
        let (packet, rest) = rest.split_at(u32::from_le_bytes(*size) as usize);
        let picture = decoder.decode_frame_owned(packet).unwrap().unwrap();
        for byte in picture.y.iter().chain(&picture.cb).chain(&picture.cr) {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
        }
        count += 1;
        data = rest;
    }
    // FNV-1a over the I420 output of ffmpeg -idct simple.
    assert_eq!((count, hash), (12, 0x1436eabb5893e395));
    assert!(decoder.decode_frame_owned(&[0xff; 8]).is_err());
}
