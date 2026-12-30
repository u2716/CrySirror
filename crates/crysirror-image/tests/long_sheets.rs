// SPDX-License-Identifier: MPL-2.0
use crysirror_image::{ImageSurface, decode_standard, encode_png_uncompressed};
use image::ImageEncoder;

#[test]
fn png_and_lossless_webp_accept_long_sheets_within_the_memory_budget() {
    for (w, h) in [(8193, 1), (1, 12000), (16384, 1)] {
        let rgba: Vec<u8> = (0..w * h * 4).map(|i| i as u8).collect();
        let bytes = encode_png_uncompressed(&ImageSurface {
            width: w,
            height: h,
            rgba: rgba.clone(),
        })
        .unwrap();
        let decoded = decode_standard(&bytes).expect("PNG over 8192 must load");
        assert_eq!((decoded.width, decoded.height), (w, h));
        assert_eq!(decoded.rgba, rgba);
        let mut data = vec![];
        image::codecs::webp::WebPEncoder::new_lossless(&mut data)
            .write_image(&rgba, w, h, image::ColorType::Rgba8)
            .unwrap();
        let decoded = decode_standard(&data).expect("WebP over 8192 must load");
        assert_eq!((decoded.width, decoded.height), (w, h));
        assert_eq!(decoded.rgba, rgba);
    }
}
