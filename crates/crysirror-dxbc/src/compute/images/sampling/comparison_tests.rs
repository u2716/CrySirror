// SPDX-License-Identifier: MPL-2.0
//! Exercise comparison filtering through decoded SM5 instructions, including
//! the resource/sampler slots, signed immediate offsets and UAV result.
use super::*;

fn depth(width: u32, height: u32, kind: ImageKind) -> Image {
    Image {
        width,
        height,
        kind,
        channels: 1,
        encoding: Encoding::Float,
        levels: vec![vec![[0; 4]; (width * height * kind.depth()) as usize]],
    }
}

fn sample_c_lz(
    input: Image,
    position: Pixel,
    offset: [i8; 2],
    filter: Filter,
    comparison: Comparison,
    reference: f32,
) -> Result<Pixel> {
    let dim = match input.kind {
        ImageKind::Plane => 3,
        ImageKind::Volume(_) => 5,
        ImageKind::Array(_) => 8,
        ImageKind::CubeArray(_) => 10,
        _ => panic!("unexpected test view"),
    };
    let [x, y, z, w] = position.map(f32::to_bits);
    let [du, dv] = offset.map(|v| v as u32 & 15);
    // dcl_resource t2, dcl_sampler s5 (comparison), dcl_uav_typed u0
    // sample_c_lz_aoffimmi(du,dv,0) r0, (x,y,z,w), t2.rrrr, s5, reference
    // store_uav_typed u0, vThreadID, r0
    #[rustfmt::skip]
    let mut tokens = [
        0x50050u32, 0,
        4 << 24 | dim << 11 | 88, 0x107002, 2, 0x5555,
        3 << 24 | 1 << 11 | 90, 0x106000, 5,
        4 << 24 | 3 << 11 | 156, 0x11e002, 0, 0x5555,
        2 << 24 | 104, 1,
        4 << 24 | 155, 1, 1, 1,
        1 << 31 | 15 << 24 | 71, 1 | du << 9 | dv << 13,
        0x1000f2, 0, 0x4002, x, y, z, w, 0x107006, 2, 0x106000, 5,
        0x4001, reference.to_bits(),
        6 << 24 | 164, 0x11e0f2, 0, 0x20e46, 0x100e46, 0,
        1 << 24 | 62,
    ];
    tokens[1] = tokens.len() as u32;
    let bytes = tokens
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let shader = crate::decode::decode(&bytes)?;
    let mut views = Images::default();
    views.inputs.insert(2, input);
    let mut output = depth(1, 1, ImageKind::Plane);
    output.channels = 4;
    output.levels[0][0] = [f32::NAN.to_bits(); 4];
    views.outputs.insert(0, output);
    views.samplers.insert(
        5,
        Sampler {
            filter,
            u: AddressMode::Repeat,
            v: AddressMode::Clamp,
            w: AddressMode::Repeat,
        },
    );
    views.comparisons.insert(5, comparison);
    let result = dispatch_resources(&shader, [1; 3], Bindings::default(), views)?;
    Ok(result.images[&0].levels[0][0].map(f32::from_bits))
}

#[test]
fn array_offsets_precede_addressing_but_never_filter_or_wrap_the_layer() -> Result<()> {
    let run = |layer| {
        let mut img = depth(4, 2, ImageKind::Array(3));
        // Layer 0 fails everywhere, layer 1 passes only at (3,1), layer 2
        // passes everywhere. The next mip is deliberately different.
        img.levels[0][8 + 7][0] = 1f32.to_bits();
        img.levels[0][16..].fill([1f32.to_bits(); 4]);
        img.levels.push(vec![[0.75f32.to_bits(); 4]; 6]);
        sample_c_lz(
            img,
            [0.1875, 0.125, layer, 1.],
            [-1, 1],
            Filter::Trilinear,
            Comparison::Less,
            0.625,
        )
    };
    // Offset footprint starts at (-0.75, 0.75). The wrapped bottom-left
    // tap at (3,1) gets weight 0.75 * 0.75, despite a failing mean depth
    // if the reference were compared only after interpolation.
    assert_eq!(run(-1.)?, [0.; 4]);
    assert_eq!(run(0.5)?, [0.; 4]);
    assert_eq!(run(0.75)?, [9. / 16.; 4]);
    assert_eq!(run(1.5)?, [1.; 4]);
    assert_eq!(run(3.)?, [1.; 4]);
    Ok(())
}

#[test]
fn cube_array_compares_before_seam_and_missing_corner_interpolation() -> Result<()> {
    let run = |position| {
        let mut img = depth(2, 2, ImageKind::CubeArray(2));
        // Only the top-left texel on +X in the second cube passes.
        img.levels[0][6 * 4][0] = 1f32.to_bits();
        sample_c_lz(
            img,
            position,
            [0; 2],
            Filter::Bilinear,
            Comparison::Less,
            0.8,
        )
    };
    // Approach the same +Z/+X seam from both sides.
    assert_eq!(run([0.75, 0.5, 1., 1.])?, [0.25; 4]);
    assert_eq!(run([1., 0.5, 1., 1.])?, [0.5; 4]);
    assert_eq!(run([1., 0.5, 0.75, 1.])?, [0.75; 4]);
    assert_eq!(run([1., 1., 1., 0.5])?, [0.; 4]);
    // At +X/+Y/+Z the missing fourth tap is the mean of the three
    // comparisons (1/3). Comparing the mean depth would instead give 0.
    for lane in run([1., 1., 1., 0.75])? {
        assert!((lane - 1. / 3.).abs() < 1e-6, "{lane}");
    }
    Ok(())
}

#[test]
fn reference_precision_tracks_view_format_without_clamping_float() -> Result<()> {
    // D3D sample_c quantizes the reference to the resource precision.
    // https://learn.microsoft.com/windows/win32/direct3dhlsl/sample-c--sm4---asm-
    let equal = |encoding, texel: f32, reference| {
        let mut img = depth(1, 1, ImageKind::Plane);
        img.encoding = encoding;
        img.levels[0][0][0] = texel.to_bits();
        sample_c_lz(
            img,
            [0.5; 4],
            [0; 2],
            Filter::Point,
            Comparison::Equal,
            reference,
        )
    };
    use Encoding::*;
    assert_eq!(equal(Float, 1., 1.25)?, [0.; 4]);
    assert_eq!(equal(Float, 0., -0.25)?, [0.; 4]);
    assert_eq!(equal(Float, -2., -2.)?, [1.; 4]);
    assert_eq!(equal(Float, 1., 1.0001)?, [0.; 4]);
    assert_eq!(equal(Half, 1., 1.0001)?, [1.; 4]);
    assert_eq!(equal(Half, 1., 1.25)?, [0.; 4]);
    assert_eq!(equal(Unorm8, 1., 1.25)?, [1.; 4]);
    assert_eq!(equal(Unorm8, 0., -0.25)?, [1.; 4]);
    assert_eq!(equal(Unorm8, 128. / 255., 0.502)?, [1.; 4]);
    Ok(())
}

#[test]
fn rejects_volume_comparisons_and_invalid_cube_footprints() {
    let run = |kind, direction, offset| {
        sample_c_lz(
            depth(1, 1, kind),
            direction,
            offset,
            Filter::Point,
            Comparison::Always,
            0.,
        )
    };
    let cube = ImageKind::CubeArray(1);
    assert!(run(ImageKind::Volume(2), [0.5; 4], [0; 2]).is_err());
    assert!(run(cube, [0.; 4], [0; 2]).is_err());
    assert!(run(cube, [0., f32::NAN, 1., 0.], [0; 2]).is_err());
    assert!(run(cube, [0., 0., 1., 0.], [-1, 0]).is_err());
}
