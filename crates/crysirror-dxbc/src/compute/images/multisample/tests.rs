// SPDX-License-Identifier: MPL-2.0
//! Execute tokenized SM5 ld_ms, samplepos and sampleinfo via the compute dispatcher.
use super::*;

const MS: u32 = 4;
const MS_ARRAY: u32 = 9;
const XYZW: u32 = 0x107e46;
const RRRR: u32 = 0x107006;

fn bound(kind: ImageKind) -> Images {
    let mut images = Images::default();
    images
        .sample_positions
        .insert(3, vec![[0.25, 0.25], [-0.25, -0.25]]);
    // Each sample has a unique red channel. These are subnormal float bit
    // patterns deliberately, since ld_ms must not flush them to zero.
    let data = (0..kind.depth() * 2 * 2 * 2)
        .map(|i| [10 + i, 100 + i, 200 + i, 300 + i])
        .collect();
    images.inputs.insert(
        3,
        Image {
            width: 2,
            height: 2,
            kind,
            channels: 4,
            encoding: Encoding::Float,
            levels: vec![data],
        },
    );
    images
}

// r1.xyz holds the texel address. r1.w supplies the dynamic sample index.
// Use a uint output to verify the exact register bits, including float results.
fn run(views: Images, dim: u32, address: Vec4, instruction: &[u32]) -> Result<Vec4> {
    run_typed(views, dim, 0x5555, address, instruction)
}

fn run_typed(mut views: Images, dim: u32, ty: u32, address: Vec4, instruction: &[u32]) -> Result<Vec4> {
    let [x, y, z, index] = address;
    // Explicit Texture2DMS<float4, 2>, unspecified count for the array.
    let count = if dim == MS { 2 } else { 0 };
    #[rustfmt::skip]
    let mut code = vec![
        0x50050u32, 0,
        4 << 24 | count << 16 | dim << 11 | 88, 0x107002, 3, ty,
        4 << 24 | 3 << 11 | 156, 0x11e002, 0, 0x4444,
        2 << 24 | 104, 2,
        4 << 24 | 155, 1, 1, 1,
        8 << 24 | 54, 0x1000f2, 1, 0x4002, x, y, z, index,
    ];
    code.extend_from_slice(instruction);
    code.extend([
        6 << 24 | 164,
        0x11e0f2,
        0,
        0x20e46,
        0x100e46,
        0, // store_uav_typed
        1 << 24 | 62,
    ]);
    code[1] = code.len() as u32;
    let bytes = code
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let program = crate::decode::decode(&bytes)?;
    views.outputs.insert(
        0,
        Image {
            width: 1,
            height: 1,
            kind: ImageKind::Plane,
            channels: 4,
            encoding: Encoding::Uint,
            levels: vec![vec![[u32::MAX; 4]]],
        },
    );
    let result = dispatch_resources(&program, [1; 3], Bindings::default(), views)?;
    Ok(result.images[&0].levels[0][0])
}

fn load(resource: u32, offset: [i8; 2]) -> [u32; 10] {
    let [u, v] = offset.map(|n| n as u32 & 15);
    // ld_ms_aoffimmi(u,v) r0, r1.xyzw, t3, r1.w
    #[rustfmt::skip]
    let words = [
        1 << 31 | 10 << 24 | 46, 1 | u << 9 | v << 13,
        0x1000f2, 0, 0x100e46, 1, resource, 3, 0x10003a, 1,
    ];
    words
}

fn position(resource: u32) -> [u32; 7] {
    [7 << 24 | 110, 0x1000f2, 0, resource, 3, 0x10003a, 1]
}

fn info(resource: u32, uint: bool) -> [u32; 5] {
    [
        5 << 24 | u32::from(uint) << 11 | 111,
        0x1000f2,
        0,
        resource,
        3,
    ]
}

#[test]
fn ld_ms_selects_one_sample_and_offsets_only_xy() -> Result<()> {
    let plane = || bound(ImageKind::Plane);
    let read = load(XYZW, [0, 0]);
    // Plane ignores z. The second sample does not address a different mip.
    assert_eq!(run(plane(), MS, [1, 0, 42, 0], &read)?, [12, 102, 202, 302]);
    assert_eq!(run(plane(), MS, [1, 0, 42, 1], &read)?, [13, 103, 203, 303]);
    let array = || bound(ImageKind::Array(2));
    // (1,0) + (-1,+1) = (0,1). Adjacent layers are eight samples apart.
    let shifted = load(RRRR, [-1, 1]);
    assert_eq!(run(array(), MS_ARRAY, [1, 0, 0, 1], &shifted)?, [15; 4]);
    assert_eq!(run(array(), MS_ARRAY, [1, 0, 1, 1], &shifted)?, [23; 4]);
    Ok(())
}

#[test]
fn ld_ms_missing_channels_are_completed_even_for_out_of_bounds_texels() -> Result<()> {
    let array = || {
        let mut images = bound(ImageKind::Array(2));
        images.inputs.get_mut(&3).unwrap().channels = 1;
        images
    };
    let read = load(XYZW, [-1, 0]);
    let alpha = 1f32.to_bits();
    assert_eq!(
        run(array(), MS_ARRAY, [1, 0, 1, 1], &read)?,
        [19, 0, 0, alpha]
    );
    for addr in [[0, 0, 1, 1], [1, 2, 1, 1], [1, 0, 2, 1]] {
        assert_eq!(run(array(), MS_ARRAY, addr, &read)?, [0, 0, 0, alpha]);
    }
    // Out-of-range sample indices are undefined for ld_ms. Reject instead
    // of reading the next texel's first sample.
    assert!(run(array(), MS_ARRAY, [1, 0, 0, 2], &read).is_err());
    Ok(())
}

#[test]
fn samplepos_uses_bound_positions_signed_components_and_index_limits() -> Result<()> {
    let query = |index, src| {
        let mut images = bound(ImageKind::Array(2));
        images.sample_positions.get_mut(&3).unwrap()[1] = [-0.375, 0.125];
        run(images, MS_ARRAY, [0, 0, 0, index], &position(src))
    };
    assert_eq!(query(0, XYZW)?, [0.25, 0.25, 0., 0.].map(f32::to_bits));
    assert_eq!(query(1, XYZW)?, [-0.375, 0.125, 0., 0.].map(f32::to_bits));
    assert_eq!(query(1, RRRR)?, [(-0.375f32).to_bits(); 4]);
    assert_eq!(query(2, XYZW)?, [0; 4]);
    assert_eq!(query(u32::MAX, XYZW)?, [0; 4]);
    Ok(())
}

#[test]
fn sample_pos_accepts_only_one_optional_zero_word() -> Result<()> {
    let mut padded = position(XYZW).to_vec();
    padded[0] = (8 << 24) | 110;
    padded.push(0);
    let query = |code: &[u32]| run(bound(ImageKind::Plane), MS, [0, 0, 0, 1], code);
    let plain = query(&position(XYZW))?;
    assert_ne!(plain, [0; 4]);
    assert_eq!(query(&padded)?, plain);
    padded[7] = 1;
    assert!(query(&padded).is_err());
    padded[7] = 0;
    padded.push(0);
    padded[0] = (9 << 24) | 110;
    assert!(query(&padded).is_err());
    Ok(())
}

#[test]
fn sampleinfo_returns_count_before_swizzle_in_float_or_uint() -> Result<()> {
    let query = |src, uint| {
        run(
            bound(ImageKind::Array(3)),
            MS_ARRAY,
            [0; 4],
            &info(src, uint),
        )
    };
    assert_eq!(query(XYZW, false)?, [2f32.to_bits(), 0, 0, 0]);
    assert_eq!(query(RRRR, false)?, [2f32.to_bits(); 4]);
    assert_eq!(query(XYZW, true)?, [2, 0, 0, 0]);
    assert_eq!(query(RRRR, true)?, [2; 4]);
    Ok(())
}

#[test]
fn unbound_msaa_returns_all_zero_but_incomplete_bindings_fail() -> Result<()> {
    for op in [&load(XYZW, [0; 2])[..], &position(XYZW), &info(RRRR, true)] {
        assert_eq!(run(Images::default(), MS, [0; 4], op)?, [0; 4]);
    }
    let check = |views| run(views, MS, [0; 4], &info(XYZW, true));
    let mut missing = bound(ImageKind::Plane);
    missing.sample_positions.clear();
    assert!(check(missing).is_err());
    let mut orphan = bound(ImageKind::Plane);
    orphan.inputs.clear();
    assert!(check(orphan).is_err());
    let mut short = bound(ImageKind::Plane);
    short.inputs.get_mut(&3).unwrap().levels[0].pop();
    assert!(check(short).is_err());
    let mut invalid = bound(ImageKind::Plane);
    invalid.sample_positions.get_mut(&3).unwrap()[1][0] = f32::NAN;
    assert!(check(invalid).is_err());
    Ok(())
}

fn compact(kind: ImageKind, samples: AttachmentSamples) -> Images {
    let mut images = Images::default();
    images.sample_positions.insert(3, vec![[0.25, 0.25], [-0.25, -0.25]]);
    images.attachments.insert(3, Attachment { width: 2, height: 2, kind, samples });
    images
}

#[test]
fn compact_depth_matches_interleaved_loads_across_samples_and_slices() -> Result<()> {
    for (kind, dim) in [(ImageKind::Plane, MS), (ImageKind::Array(1), MS_ARRAY),
                        (ImageKind::Array(2), MS_ARRAY)] {
        let n = kind.depth() * 4;
        let depth = || compact(kind, AttachmentSamples::Depth(
            (0..2).flat_map(|s| (0..n).map(move |i| f32::from_bits(10 + 2 * i + s))).collect()
        ));
        for addr in [[1, 0, 0, 0], [1, 0, 0, 1], [1, 0, 1, 1], [0, 0, 0, 1]] {
            let mut expanded = bound(kind);
            expanded.inputs.get_mut(&3).unwrap().channels = 1;
            let op = load(XYZW, [-1, 1]);
            assert_eq!(run(depth(), dim, addr, &op)?, run(expanded, dim, addr, &op)?);
        }
        assert!(run(depth(), dim, [0, 0, 0, 2], &load(RRRR, [0; 2])).is_err());
    }
    let depth = compact(ImageKind::Plane, AttachmentSamples::Depth(vec![0.875; 8]));
    assert_eq!(run(depth, MS, [1, 1, 42, 1], &load(XYZW, [0; 2]))?,
        [0.875, 0., 0., 1.].map(f32::to_bits));
    Ok(())
}

#[test]
fn compact_stencil_preserves_green_channel_and_ms_queries() -> Result<()> {
    let stencil = || compact(ImageKind::Array(2), AttachmentSamples::Stencil((128..144).collect()));
    let query = |address, ins: &[u32]| run_typed(stencil(), MS_ARRAY, 0x4444, address, ins);
    // [sample 1][slice 1][y 1][x 0] is byte 14, not interleaved byte 13.
    let read = load(XYZW, [-1, 1]);
    assert_eq!(query([1, 0, 1, 1], &read)?, [0, 142, 0, 1]);
    assert_eq!(query([1, 0, 1, 0], &read)?, [0, 134, 0, 1]);
    assert_eq!(query([0, 0, 0, 1], &read)?, [0, 0, 0, 1]);
    assert_eq!(query([1, 0, 2, 1], &read)?, [0, 0, 0, 1]);
    assert_eq!(query([0; 4], &info(XYZW, true))?, [2, 0, 0, 0]);
    assert_eq!(query([0, 0, 0, 1], &position(XYZW))?, [-0.25, -0.25, 0., 0.].map(f32::to_bits));
    assert_eq!(query([0, 0, 0, 2], &position(XYZW))?, [0; 4]);
    let resinfo = [7 << 24 | 2 << 11 | 61, 0x1000f2, 0, 0x10000a, 1, XYZW, 3];
    assert_eq!(query([0; 4], &resinfo)?, [2, 2, 2, 1]);
    assert_eq!(query([1, 0, 0, 0], &resinfo)?, [0, 0, 0, 1]);
    let one = compact(ImageKind::Array(1), AttachmentSamples::Stencil(vec![199; 8]));
    assert_eq!(run_typed(one, MS_ARRAY, 0x4444, [0; 4], &resinfo)?, [2, 2, 1, 1]);
    Ok(())
}

#[test]
fn compact_attachment_rejects_wrong_type_shape_count_and_conflicting_srv() {
    let check = |images| run(images, MS, [0; 4], &info(XYZW, true));
    let depth = || compact(ImageKind::Plane, AttachmentSamples::Depth(vec![0.; 8]));
    assert!(check(compact(ImageKind::Plane, AttachmentSamples::Stencil(vec![0; 8]))).is_err());
    assert!(check(compact(ImageKind::Array(1), AttachmentSamples::Depth(vec![0.; 8]))).is_err());
    assert!(check(compact(ImageKind::Plane, AttachmentSamples::Depth(vec![0.; 7]))).is_err());
    let mut missing = depth();
    missing.sample_positions.clear();
    assert!(check(missing).is_err());
    let mut extra = depth();
    extra.sample_positions.get_mut(&3).unwrap().push([0., 0.]);
    assert!(check(extra).is_err());
    let mut overflow = depth();
    let view = overflow.attachments.get_mut(&3).unwrap();
    view.width = u32::MAX;
    view.height = u32::MAX;
    assert!(check(overflow).is_err());
    let mut both = depth();
    both.inputs = bound(ImageKind::Plane).inputs;
    assert!(check(both).is_err());
    let mut wrong_slot = depth();
    let view = wrong_slot.attachments.remove(&3).unwrap();
    wrong_slot.attachments.insert(0, view);
    wrong_slot.sample_positions.clear();
    assert!(check(wrong_slot).is_err());
}
