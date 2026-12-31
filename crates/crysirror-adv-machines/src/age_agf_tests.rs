// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::player::{Output, State};

fn mmx_op(op: u32, args: &[u32]) -> Result<Copy> {
    let b = blit_op(b"SYS3288 ", op, args)?;
    assert!(b.mmx);
    assert!(blit_op(b"SYS3290 ", op, args)?.mmx);
    Ok(b)
}
fn blit_op(revision: &[u8; 8], op: u32, args: &[u32]) -> Result<Copy> {
    let n = 1 + 2 * args.len() as u32;
    let mut bytes = revision.to_vec();
    for v in [8, 0, 2, 2, 0, 0, 28, 0, n, 0, n, 0, n, op]
        .into_iter()
        .chain(args.iter().flat_map(|&n| [0, n]))
    {
        bytes.extend(v.to_le_bytes());
    }
    let mut state = State::default();
    let Output::Blit(b) = crate::age::Script::new(bytes)?.step(&mut state)? else {
        panic!("expected surface blit")
    };
    assert_eq!(state.pc, n);
    Ok(b)
}
fn row(bytes: &[u8]) -> Bitmap {
    Bitmap {
        size: [bytes.len() as u32 / 4, 1],
        rgba: Arc::from(bytes),
    }
}
#[test]
fn sys3288_tint_truncates_terms_and_clips_without_moving_source() -> Result<()> {
    let b = mmx_op(0x1e, &[3, 4, 0, 0, 3, 1, 8, 0x010301])?;
    let src = row(&[1, 3, 1, 255, 0, 255, 0, 255, 200, 200, 200, 255]);
    let mut dst = row(&[8, 9, 10, 255, 10, 20, 30, 255, 20, 21, 22, 255]);
    let mut age = crate::age::Display::default();
    age.clips.insert(4, [1, 0, 2, 1]);
    dst.blit(&src, None, b, &age);
    assert_eq!(&*dst.rgba, &[8, 9, 10, 255, 0, 2, 0, 255, 20, 21, 0, 255]);
    Ok(())
}
#[test]
fn sys3288_copy_uses_alpha_or_key_from_ninth_operand() -> Result<()> {
    let mut src = row(&[0, 255, 0, 128, 0, 255, 0, 255, 8, 9, 10, 0]);
    let mut age = crate::age::Display::default();
    age.install_plane(3, Plane::extract(b"ACGF\x02\0\0\0", &mut src).unwrap());
    let dst = row(&[0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]);
    let draw = |mode| -> Result<Bitmap> {
        let mut out = dst.clone();
        let b = mmx_op(0x11, &[3, 4, 0, 0, 3, 1, 0, 0, mode])?;
        out.blit(&src, None, b, &age);
        Ok(out)
    };
    assert_eq!(
        &*draw(1)?.rgba,
        &[0, 127, 0, 255, 0, 255, 0, 255, 0, 0, 0, 255]
    );
    assert_eq!(
        &*draw(0)?.rgba,
        &[0, 0, 0, 255, 0, 0, 0, 255, 8, 9, 10, 255]
    );
    Ok(())
}
fn aci(kind: u32, level: u8) -> Vec<u8> {
    let mut bytes = b"ACIF".to_vec();
    for n in [kind, 0, 0, 1, 1, 1, 1, 1] {
        bytes.extend(n.to_le_bytes());
    }
    bytes.push(level);
    bytes
}
#[test]
fn aci_cache_is_per_player_and_holds_ten_resource_ids() -> Result<()> {
    let masks = Masks::default();
    let first = masks.get(0, || Ok(aci(2, 127)))?;
    assert!(Arc::ptr_eq(
        &first,
        &masks.get(0, || panic!("unnecessary I/O"))?
    ));
    for id in 1..=10 {
        masks.get(id, || Ok(aci(2, id as u8)))?;
    }
    assert_eq!(masks.get(0, || Ok(aci(2, 99)))?.data[0], 99);
    assert_eq!(Masks::default().get(0, || Ok(aci(2, 33)))?.data[0], 33);
    assert_eq!(first.data[0], 127);
    Ok(())
}
#[test]
fn aci_levels_are_not_eight_bit_alpha() -> Result<()> {
    let masks = Masks::default();
    assert!(masks.get(7, || Ok(aci(1, 17))).is_err());
    let levels = masks.get(7, || Ok(aci(1, 16)))?;
    assert_eq!(levels.data[0], 16);
    let src = row(&[255, 0, 0, 255]);
    let b = Copy {
        blend: Some(Blend::Pair(1, 0, false)),
        src: src.bounds(),
        dst: src.bounds(),
        ..Default::default()
    };
    let err = levels
        .blend(&src, &src, src.clone(), b, Default::default())
        .err()
        .expect("no verified two-colour worker");
    assert!(err.to_string().contains("two-colour"));
    Ok(())
}

#[test]
fn sys3087_mirror_counts_from_destination_edge_before_dividing() -> Result<()> {
    for mirror in [0, 1, 2] {
        let vertical = mirror == 2;
        let (w, h, dw, dh) = if vertical { (1, 5, 1, 3) } else { (5, 1, 3, 1) };
        let b = blit_op(
            b"SYS3087 ",
            0xe,
            &[3, 4, 0, 0, w, h, 0, 0, dw, dh, 1, mirror],
        )?;
        let mut src = row(&[
            1, 0, 0, 255, 2, 0, 0, 255, 3, 0, 0, 255, 4, 0, 0, 255, 5, 0, 0, 255,
        ]);
        src.size = [w, h];
        let mut dst = row(&[0; 12]);
        dst.size = [dw, dh];
        dst.blit(&src, None, b, &crate::age::Display::default());
        let red: Vec<_> = dst.rgba.chunks_exact(4).map(|p| p[0]).collect();
        assert_eq!(red, if mirror == 0 { [1, 3, 4] } else { [4, 2, 1] });
    }
    Ok(())
}
#[test]
fn sys3288_mirror_ignores_logical_clips_but_tint_refuses_bad_read() -> Result<()> {
    let mut age = crate::age::Display::default();
    age.clips.insert(3, [1, 0, 1, 1]);
    let src = row(&[1, 2, 3, 255, 4, 5, 6, 255]);
    let mut dst = row(&[0; 8]);
    let b = mmx_op(0xe, &[3, 4, 0, 0, 2, 1, 0, 0, 2, 1, 1, 1])?;
    dst.blit(&src, None, b, &age);
    assert_eq!(&*dst.rgba, &[4, 5, 6, 255, 1, 2, 3, 255]);
    let b = mmx_op(0x1e, &[3, 4, 0, 0, 2, 1, 16, 0x112233])?;
    dst.blit(&src, None, b, &age);
    assert_eq!(&*dst.rgba, &[4, 5, 6, 255, 1, 2, 3, 255]);
    Ok(())
}

fn picture(alpha: &[u8]) -> Result<(Bitmap, Plane)> {
    let mut bytes = b"ACGF".to_vec();
    let width = alpha.len() as u32;
    for v in [2u32, 0] {
        bytes.extend(v.to_le_bytes());
    }
    let mut info = [0u8; 56];
    info[20..24].copy_from_slice(&width.to_le_bytes());
    info[24] = 1;
    info[30] = 32;
    let mut add = |data: &[u8]| {
        let n = data.len() as u32;
        for v in [n, 0, n] {
            bytes.extend(v.to_le_bytes());
        }
        bytes.extend(data);
    };
    add(&info);
    add(&[0, 255, 0, 0].repeat(alpha.len()));
    bytes.extend(b"ACIF");
    for v in [2, 0, 0, width, 1, width, 0, width] {
        bytes.extend(v.to_le_bytes());
    }
    bytes.extend(alpha);
    let mut image = decode(&bytes)?;
    let plane = Plane::extract(&bytes, &mut image).unwrap();
    assert!(image.rgba.chunks_exact(4).all(|p| p[3] == 255));
    Ok((image, plane))
}

#[test]
fn sys3288_acif_survives_writing_rgb_and_restoring_then_releases_with_slot() -> Result<()> {
    let (mut src, plane) = picture(&[0, 128, 255])?;
    let mut age = crate::age::Display::default();
    age.install_plane(3, plane);
    src.fill([0, 0, 3, 1, 0xff0000ffu32 as i32], None);
    let mut restored: crate::age::Display = serde_json::from_slice(&serde_json::to_vec(&age)?)?;
    let mut params = crate::age::Display::default();
    params.copy_plane(&restored, 3);
    restored.drop_plane(3);
    let mut dst = row(&[255, 0, 0, 255].repeat(3));
    let b = mmx_op(0x11, &[3, 4, 0, 0, 3, 1, 0, 0, 1])?;
    dst.blit(&src, None, b, &params);
    assert_eq!(
        &*dst.rgba,
        &[255, 0, 0, 255, 127, 0, 127, 255, 0, 0, 255, 255]
    );
    assert!(params.picture_alpha(3, [1, 3]).is_none());
    params.copy_plane(&restored, 3);
    dst.blit(&src, None, b, &params);
    assert_eq!(dst.rgba, src.rgba);
    Ok(())
}

#[test]
fn sys3288_pair_with_an_opaque_plane_keeps_green_and_applies_level_after_alpha() -> Result<()> {
    let (src, plane) = picture(&[255, 128, 0])?;
    let other = row(&[255, 0, 0, 255].repeat(3));
    let mut dst = row(&[0; 12]);
    let mut age = crate::age::Display::default();
    // 0x16 does not change the fixed green key in the MMX worker.
    age.keys.insert(3, 0xff0000);
    let b = mmx_op(0x1f, &[3, 4, 5, 0, 0, 3, 1, 0, 0, 3, 1, 8])?;
    dst.blit(&src, Some(&other), b, &age);
    assert_eq!(dst.rgba, other.rgba);
    age.install_plane(3, plane);
    dst.blit(&src, Some(&other), b, &age);
    assert_eq!(
        &*dst.rgba,
        &[127, 127, 0, 255, 191, 63, 0, 255, 255, 0, 0, 255]
    );
    let add = mmx_op(0x34, &[3, 4, 5, 0, 0, 3, 1, 0, 0, 3, 1, 8])?;
    dst.blit(&src, Some(&other), add, &age);
    assert_eq!(dst.rgba, other.rgba);
    Ok(())
}

#[test]
fn sys3288_pair_clips_both_source_addresses_together_without_resampling() -> Result<()> {
    let src = row(&[11, 0, 0, 255, 22, 0, 0, 255, 33, 0, 0, 255]);
    let other = row(&[
        0, 0, 0, 255, 1, 0, 0, 255, 2, 0, 0, 255, 3, 0, 0, 255, 4, 0, 0, 255,
    ]);
    let mut age = crate::age::Display::default();
    age.clips.insert(3, [1, 0, 2, 1]);
    age.clips.insert(4, [0, 0, 3, 1]);
    age.clips.insert(5, [1, 0, 4, 1]);
    for (op, level, red) in [(0x1f, 0, 22), (0x34, 16, 24)] {
        let mut dst = row(&[99, 0, 0, 255].repeat(5));
        let b = mmx_op(op, &[3, 4, 5, 0, 0, 3, 1, 1, 0, 4, 1, level])?;
        dst.blit(&src, Some(&other), b, &age);
        assert_eq!(
            dst.rgba.chunks_exact(4).map(|p| p[0]).collect::<Vec<_>>(),
            [99, 99, red, 99, 99]
        );
    }
    Ok(())
}

#[test]
fn intermediate_sys3_tints_and_stretches_use_whole_physical_rectangles() -> Result<()> {
    let src = row(&[1, 3, 1, 255, 3, 1, 3, 255]);
    let original = row(&[4, 4, 4, 255, 9, 9, 9, 255]);
    let mut age = crate::age::Display::default();
    age.clips.insert(3, [1, 0, 1, 1]);
    age.clips.insert(4, [1, 0, 1, 1]);
    for rev in [b"SYS3309 ", b"SYS3321 ", b"SYS3324 "] {
        let mut dst = original.clone();
        let mut tint = blit_op(rev, 0x1e, &[3, 4, 0, 0, 2, 1, 8, 0x010301])?;
        dst.blit(&src, None, tint, &age);
        assert_eq!(&*dst.rgba, &[0, 2, 0, 255, 1, 1, 1, 255]);
        tint.src[2] = 3;
        tint.dst[2] = 3;
        let mut dst = original.clone();
        dst.blit(&src, None, tint, &age);
        assert_eq!(dst.rgba, original.rgba);
        let mut copy = blit_op(rev, 0xb, &[3, 4, 0, 0, 2, 1, 0, 0, 2, 1, 1])?;
        copy.dst[0] = -1;
        dst.blit(&src, None, copy, &age);
        assert_eq!(dst.rgba, original.rgba);
        copy.dst[0] = 0;
        dst.blit(&src, None, copy, &age);
        assert_eq!(dst.rgba, src.rgba);
    }
    let mut dst = original.clone();
    let tint = blit_op(b"SYS3335 ", 0x1e, &[3, 4, 0, 0, 2, 1, 8, 0x010301])?;
    dst.blit(&src, None, tint, &age);
    assert_eq!(&*dst.rgba, &[4, 4, 4, 255, 1, 1, 1, 255]);
    Ok(())
}

#[test]
fn sys3_later_blends_address_the_plane_and_keep_plain_copy_clipping() -> Result<()> {
    let src = row(&[255, 0, 0, 255, 255, 0, 0, 255]);
    let mut age = crate::age::Display::default();
    age.install_plane(
        3,
        Plane {
            size: [2, 1],
            alpha: vec![0, 128].into(),
        },
    );
    age.clips.insert(4, [1, 0, 1, 1]);
    for rev in [b"SYS3309 ", b"SYS3321 ", b"SYS3324 ", b"SYS3335 "] {
        let copy = blit_op(rev, 0x11, &[3, 4, 0, 0, 2, 1, 0, 0, 1])?;
        let mut dst = row(&[0, 0, 255, 255, 0, 0, 255, 255]);
        dst.blit(&src, None, copy, &age);
        assert_eq!(&*dst.rgba, &[0, 0, 255, 255, 127, 0, 127, 255]);
        let mut dst = row(&[0, 0, 255, 255, 0, 0, 255, 255]);
        let pair = blit_op(rev, 0x1f, &[3, 4, 5, 0, 0, 2, 1, 0, 0, 2, 1, 8])?;
        let white = row(&[255; 8]);
        dst.blit(&src, Some(&white), pair, &age);
        // 0x1f: the alpha plane (128) at half strength leaves 64 of the old pixel.
        assert_eq!(&*dst.rgba, &[0, 0, 255, 255, 255, 191, 191, 255]);
    }
    Ok(())
}
