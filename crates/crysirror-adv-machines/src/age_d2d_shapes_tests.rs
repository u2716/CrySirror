// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::age::LOCAL;
use crysirror_core::state::ClientId;
use crysirror_core::{image_processing::RgbaImage, vector_scene::VectorSceneSpec};
use crysirror_image::{ImageSurface, vector_scene::render};
use std::sync::Arc;

fn run(s: &mut State, rev: &[u8; 8], words: &[u32]) -> Result<()> {
    let end = words.len() as u32;
    let mut bytes = rev.to_vec();
    for v in [16, 16, 4, 2, 0, 0, 28, 0, end, 0, end, 0, end]
        .into_iter()
        .chain(words.iter().copied())
    {
        bytes.extend(v.to_le_bytes());
    }
    s.pc = 0;
    Script::new(bytes)?.step(s)?;
    assert_eq!(s.pc, end);
    Ok(())
}

fn paint(s: &State, image: Option<[u8; 4]>) -> Result<ImageSurface> {
    let mut spec = VectorSceneSpec {
        size: [32, 32],
        clear: [0; 4],
        bitmaps: Default::default(),
        nodes: vec![],
    };
    if let Some(pixel) = image {
        spec.bitmaps.insert(
            44,
            Arc::new(RgbaImage::new(ClientId(1), [1, 1], Arc::from(pixel))?),
        );
    }
    let Some(Kind::Path {
        brush,
        commands,
        stroke,
    }) = &s.age.d2d.records[&7].kind
    else {
        panic!("missing retained path")
    };
    if let Some(b) = s.age.d2d.brushes.get(brush) {
        spec.nodes
            .push(node(commands, *stroke, b.clone(), IDENTITY));
    }
    render(&spec, &|| Ok(()))
}
fn pixel(img: &ImageSurface, x: usize, y: usize) -> [u8; 4] {
    let offset = 4 * (32 * y + x);
    img.rgba[offset..offset + 4].try_into().unwrap()
}

#[test]
fn ellipse_uses_live_brush_slot_and_solid_alpha_saturates() -> Result<()> {
    let mut s = State::default();
    let rev = b"SYS4482 ";
    run(&mut s, rev, &[0x384, 0, 9, 0, 300, 0, 0xff345678])?;
    run(
        &mut s,
        rev,
        &[0x390, 0, 7, 0, 9, 0, 16, 0, 16, 0, 12, 0, 6, 0, u32::MAX],
    )?;
    let img = paint(&s, None)?;
    assert_eq!(pixel(&img, 16, 16), [0x34, 0x56, 0x78, 255]);
    assert_eq!(pixel(&img, 25, 16), [0x34, 0x56, 0x78, 255]);
    assert_eq!(pixel(&img, 16, 25), [0; 4]);
    run(&mut s, rev, &[0x392, 0, 9])?;
    assert!(!s.age.d2d.brushes.contains_key(&9));
    assert_eq!(pixel(&paint(&s, None)?, 16, 16), [0; 4]);
    run(&mut s, rev, &[0x384, 0, 9, 0, 128, 0, 0xff0000])?;
    assert_eq!(pixel(&paint(&s, None)?, 16, 16), [255, 0, 0, 128]);
    assert!(run(&mut s, rev, &[0x392, 0, 10]).is_err());
    Ok(())
}

#[test]
fn fld_polyline_open_stroke_implicit_fill_and_short_array_preserves_path() -> Result<()> {
    let mut s = State::default();
    let rev = b"SYS4485 ";
    s.ints.insert(LOCAL, 7);
    for (i, value) in [4f32, 28., 28., 4., 4., 28.].into_iter().enumerate() {
        s.floats.insert(LOCAL + i as u32, value.to_bits());
    }
    run(&mut s, rev, &[0x384, 0, 90, 0, 255, 0, 0xffff00])?;
    let line = |count, stroke| [0x393, 9, 0, 0, 90, 10, 0, 10, 3, 0, count, 0, stroke];
    run(&mut s, rev, &line(3, 2))?;
    let stroke = paint(&s, None)?;
    assert_eq!(pixel(&stroke, 12, 4), [255, 255, 0, 255]);
    assert_eq!(pixel(&stroke, 16, 16), [0; 4]);
    assert_eq!(pixel(&stroke, 20, 10), [0; 4]);
    run(&mut s, rev, &line(1, 0))?;
    assert_eq!(paint(&s, None)?.rgba, stroke.rgba);
    assert!(run(&mut s, rev, &line(14, 0)).is_err());
    run(&mut s, rev, &line(3, 0))?;
    let filled = paint(&s, None)?;
    assert_eq!(pixel(&filled, 20, 10), [255, 255, 0, 255]);
    assert_eq!(pixel(&filled, 10, 20), [0; 4]);
    Ok(())
}

#[test]
fn radial_local_stops_origin_offset_ellipse_and_short_count() -> Result<()> {
    let mut s = State::default();
    let rev = b"SYS4482 ";
    for (i, value) in [0f32, 0.5, 1.].into_iter().enumerate() {
        s.floats.insert(LOCAL + i as u32, value.to_bits());
    }
    for (i, c) in [511, 255, 255, 0x12ff0000, 0x00ff00, 0x0000ff]
        .into_iter()
        .enumerate()
    {
        s.ints.insert(LOCAL + i as u32, c);
    }
    let radial = |count| {
        [
            0x386, 0, 1, 10, 0, 9, 0, 9, 3, 0, count, 0, 16, 0, 16, 0, 4, 0, 0, 0, 12, 0, 6,
        ]
    };
    run(&mut s, rev, &radial(3))?;
    run(&mut s, rev, &radial(1))?;
    let VectorBrush::RadialGradient { stops, .. } = &s.age.d2d.brushes[&1] else {
        panic!()
    };
    assert_eq!(stops[0].color, [255, 0, 0, 255]);
    assert_eq!(stops[1].offset, 0.5);
    run(
        &mut s,
        rev,
        &[0x390, 0, 7, 0, 1, 0, 16, 0, 16, 0, 15, 0, 15, 0, 0],
    )?;
    let img = paint(&s, None)?;
    assert!(pixel(&img, 20, 16)[0] > 180);
    assert!(pixel(&img, 12, 16)[1] > 180);
    assert_eq!(pixel(&img, 16, 24), [0, 0, 255, 255]);
    Ok(())
}

#[test]
fn bitmap_brush_pads_latest_surface_and_empty_replacement_removes_slot() -> Result<()> {
    let mut s = State::default();
    let rev = b"SYS4485 ";
    s.age.sources.insert(44, u32::MAX);
    run(&mut s, rev, &[0x391, 0, 92, 0, 44])?;
    run(
        &mut s,
        rev,
        &[0x390, 0, 7, 0, 92, 0, 16, 0, 16, 0, 9, 0, 6, 0, 0],
    )?;
    for color in [[200, 10, 80, 255], [10, 170, 80, 255]] {
        let img = paint(&s, Some(color))?;
        assert_eq!(pixel(&img, 20, 16), color);
        assert_eq!(pixel(&img, 2, 2), [0; 4]);
    }
    run(&mut s, rev, &[0x391, 0, 92, 0, 45])?;
    assert!(!s.age.d2d.brushes.contains_key(&92));
    Ok(())
}
