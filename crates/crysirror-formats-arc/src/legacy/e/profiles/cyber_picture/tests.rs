// SPDX-License-Identifier: MPL-2.0
//! Self-made volumes with different delimiters and field orders.
use super::*;
use crysirror_core::{service::MemoryAssetReader, state::ClientId};

/// Field positions: base, width, height, alpha, pixels, flags, map.
struct Title {
    delimiters: [u8; 3],
    fields: usize,
    order: [Option<usize>; 7],
    untyped: bool,
}

impl Title {
    fn encode(&self, kind: u8, values: [u32; 7], body: &[&[u8]]) -> Vec<u8> {
        let [radix, end, zero] = self.delimiters;
        let mut header = vec![0; self.fields];
        for (at, value) in self.order.iter().zip(values) {
            if let Some(at) = at {
                header[*at] = value;
            }
        }
        let mut out = if self.untyped { vec![end] } else { vec![kind, end] };
        let base = u32::from(radix);
        let digit = |n: u32| if n == 0 { zero } else { n as u8 };
        for value in header {
            out.push(digit(value % base));
            out.extend(vec![radix; (value / base / base) as usize]);
            out.extend([digit(value / base % base), end]);
        }
        out.extend(body.concat());
        out
    }

    fn open(&self, members: &[Vec<u8>]) -> Result<Vec<Option<ImageSurface>>> {
        let cx = DecodeContext::new(ClientId(1));
        let volume = Arc::new(MemoryAssetReader(members.concat().into()));
        let mut bank = Bank::default();
        let mut offset = 0;
        for data in members {
            let size = data.len() as u64;
            let entry = crate::CyberworksPathEntry {
                width: 18,
                file_id: 0,
                kind: *b"b0",
                volume: 0,
                offset,
                size,
                stored_size: size,
            };
            bank.add(&cx, volume.clone(), &entry, self.untyped)?;
            offset += size;
        }
        let pictures = bank.finish(false);
        let row = ArchiveEntry {
            id: 0,
            path: "0.png".into(),
            size: 0,
            stored_size: 0,
            metadata: serde_json::Value::Null,
        };
        (0..members.len())
            .map(|i| {
                let Some((size, Plan::Decode(run))) = pictures.plan(i, &cx) else {
                    return Ok(None);
                };
                let png = run(&[], &row, &cx)?;
                ensure!(png.len() as u64 == size, "declared size");
                crysirror_image::decode_standard(&png).map(Some)
            })
            .collect()
    }
}

const WIDTH: u32 = 201;
const HEIGHT: u32 = 100;
const ROW: usize = 604;

fn plane(seed: usize) -> Vec<u8> {
    (0..ROW * HEIGHT as usize)
        .map(|i| (i * 7 + seed) as u8)
        .collect()
}
fn full(title: &Title, slot: u32, seed: usize) -> Vec<u8> {
    let data = plane(seed);
    title.encode(b'a', [slot, WIDTH, HEIGHT, 0, data.len() as u32, 0, 0], &[&data])
}
fn pixel(image: &ImageSurface, n: usize) -> [u8; 4] {
    image.rgba[n * 4..n * 4 + 4].try_into().unwrap()
}

#[test]
fn two_map_layout_is_recovered_with_and_without_the_type_byte() -> Result<()> {
    for (untyped, delimiters) in [
        (false, [0xc7, 0xfb, 0xfa]),
        (true, [0xd1, 0xe0, 0xf3]),
        (false, [0xe9, 0xef, 0xfb]),
    ] {
        let title = Title {
            delimiters,
            fields: 8,
            order: [None, Some(6), Some(7), Some(2), Some(4), Some(1), Some(0)],
            untyped,
        };
        // Pixel 0 is solid, pixel 1 blended, the others clear.
        let size = (WIDTH * HEIGHT / 8 + 1) as usize;
        let (mut solid, mut blended) = (vec![0; size], vec![0; size]);
        solid[0] = 1;
        blended[0] = 2;
        let masked = title.encode(
            b'a',
            [0, WIDTH, HEIGHT, 3, 6, 6, size as u32],
            &[&solid, &blended, &[90; 3], &[1, 2, 3, 4, 5, 6]],
        );
        let images = title.open(&[full(&title, 0, 1), masked, full(&title, 2, 9)])?;
        // Rows run from the bottom.
        let first = ((HEIGHT - 1) * WIDTH) as usize;
        let image = images[0].as_ref().context("complete picture")?;
        assert_eq!([image.width, image.height], [WIDTH, HEIGHT]);
        let data = plane(1);
        assert_eq!(pixel(image, first), [data[2], data[1], data[0], 255]);
        let image = images[1].as_ref().context("masked picture")?;
        assert_eq!(pixel(image, first), [3, 2, 1, 255]);
        assert_eq!(pixel(image, first + 1), [6, 5, 4, 90]);
        assert_eq!(pixel(image, first + 2), [0; 4]);
    }
    Ok(())
}

#[test]
fn differences_use_the_named_or_the_preceding_base() -> Result<()> {
    for named in [true, false] {
        let title = Title {
            delimiters: [0xe9, 0xef, 0xfb],
            fields: 12,
            order: [
                named.then_some(0),
                Some(3),
                Some(5),
                Some(9),
                Some(10),
                Some(11),
                Some(7),
            ],
            untyped: false,
        };
        let size = (ROW * HEIGHT as usize / 3).div_ceil(8);
        // The first pixel of the raw buffer is replaced.
        let patch = |base: u32| {
            let mut map = vec![0; (WIDTH * HEIGHT).div_ceil(8) as usize];
            map[0] = 1;
            assert!(map.len() <= size);
            title.encode(
                b'a',
                [base, WIDTH, HEIGHT, 0, 3, 1, map.len() as u32],
                &[&map, &[1, 2, 3]],
            )
        };
        let images = title.open(&[
            full(&title, 0, 1),
            full(&title, 1, 50),
            patch(0),
            patch(1),
        ])?;
        let first = ((HEIGHT - 1) * WIDTH) as usize;
        for (index, seed) in [(2, if named { 1 } else { 50 }), (3, 50)] {
            let image = images[index].as_ref().context("difference")?;
            assert_eq!(pixel(image, first), [3, 2, 1, 255]);
            let data = plane(seed);
            assert_eq!(pixel(image, first + 1), [data[5], data[4], data[3], 255]);
        }
    }
    Ok(())
}

#[test]
fn unrelated_members_stay_unavailable() -> Result<()> {
    let title = Title {
        delimiters: [0xe9, 0xef, 0xfb],
        fields: 8,
        order: [None; 7],
        untyped: false,
    };
    let noise = |seed: usize| [b"a\xef".as_slice(), &plane(seed)].concat();
    let images = title.open(&[noise(1), noise(2), b"x".to_vec()])?;
    assert!(images.iter().all(Option::is_none));
    Ok(())
}

#[test]
fn wrapped_png_uses_the_declared_length() {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    let data = |head: &[u8]| [head, PNG].concat();
    let find = |data: &[u8]| wrapped_png(data, data.len() as u64);
    assert_eq!(find(&data(b"c\0\0\0\0")), Some(5));
    assert_eq!(find(&data(b"b\0\0\0\x08")), Some(5));
    assert_eq!(find(&data(b"b\0\0\0\x08pad")), Some(8));
    assert_eq!(find(&data(b"c\0\0\0\x09")), None);
    assert_eq!(find(&data(b"x\0\0\0\0")), None);
}
