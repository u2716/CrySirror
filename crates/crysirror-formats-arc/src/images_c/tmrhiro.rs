// SPDX-License-Identifier: MPL-2.0
//! GRD planes are bottom-up, cropped within a logical canvas. Keeping the
//! origin in the canvas lets all clients use ordinary layer positioning.
use super::common::Cursor;
use anyhow::{Context, Result, ensure};
use crysirror_image::{ImageSurface, rgba_len};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
pub(super) fn probe(b: &[u8]) -> bool {
    b.len() >= 32
        && matches!(b[0], 1 | 2)
        && matches!(b[1], 1 | 0xa1 | 0xa2)
        && matches!(b[6], 24 | 32)
        && b[7] == 0
        && b[16..32]
            .chunks_exact(4)
            .map(|v| u32::from_le_bytes(v.try_into().unwrap()) as u64)
            .sum::<u64>()
            + 32
            == b.len() as u64
}
pub(super) fn decode(b: &[u8]) -> Result<ImageSurface> {
    ensure!(probe(b), "invalid Tmr-Hiro GRD header");
    let mut c = Cursor::at(b, 2)?;
    let (width, height, depth) = (c.u16()? as u32, c.u16()? as u32, c.u16()?);
    let [l, r, t, bottom] = [
        c.u16()? as usize,
        c.u16()? as usize,
        c.u16()? as usize,
        c.u16()? as usize,
    ];
    ensure!(
        l < r && r <= width as usize && t < bottom && bottom <= height as usize,
        "invalid GRD bounds"
    );
    let sizes = [c.u32()?, c.u32()?, c.u32()?, c.u32()?];
    ensure!(depth == 32 || sizes[0] == 0, "unexpected GRD alpha");
    let n = (r - l) * (bottom - t);
    let mut rgba = vec![0; rgba_len(width, height)?];
    for (ch, len) in [3, 0, 1, 2].into_iter().zip(sizes) {
        let raw = c.take(len as usize)?;
        let plane = match (ch, len, b[1]) {
            (3, 0, _) => vec![255; n],
            (_, _, 1) => rle(raw, n)?,
            (_, _, 0xa1) => rle(&huffman(raw, n)?, n)?,
            _ => lz(&huffman(raw, n)?, n)?,
        };
        for (i, row) in plane.chunks_exact(r - l).enumerate() {
            let start = ((height as usize - 1 - t - i) * width as usize + l) * 4;
            for (dst, src) in rgba[start..].chunks_exact_mut(4).zip(row) {
                dst[ch] = *src
            }
        }
    }
    Ok(ImageSurface {
        width,
        height,
        rgba,
    })
}
fn rle(data: &[u8], n: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(n);
    let mut c = Cursor::new(data);
    while !c.rest().is_empty() {
        let code = c.u8()?;
        let len = (code & 127) as usize;
        ensure!(len <= n - out.len(), "GRD run overflow");
        if code >= 128 {
            out.resize(out.len() + len, c.u8()?)
        } else {
            out.extend_from_slice(c.take(len)?)
        }
    }
    // 0x426480 stops at the end of the last complete packet. Some 2006
    // planes leave their last two pixels unwritten in the cleared buffer.
    if n > 2 && out.len() == n - 2 {
        out.resize(n, 0);
    }
    ensure!(out.len() == n, "incomplete GRD plane");
    Ok(out)
}
fn huffman(data: &[u8], n: usize) -> Result<Vec<u8>> {
    let mut c = Cursor::new(data);
    let len = c.u32()? as usize;
    c.skip(4)?;
    ensure!(len <= n * 3 + 12, "GRD code limit");
    let mut heap = BinaryHeap::new();
    for id in 0..256usize {
        heap.push(Reverse((c.u32()? as u64, id)))
    }
    let mut tree = [[0; 2]; 255];
    for (i, pair) in tree.iter_mut().enumerate() {
        let Reverse((a, x)) = heap.pop().unwrap();
        let Reverse((b, y)) = heap.pop().unwrap();
        *pair = [x, y];
        heap.push(Reverse((a + b, 256 + i)));
    }
    let mut out = Vec::with_capacity(len);
    let mut bits = c
        .rest()
        .iter()
        .flat_map(|v| (0..8).map(move |i| ((v >> i) & 1) as usize));
    for _ in 0..len {
        let mut node = 510;
        while node >= 256 {
            node = tree[node - 256][bits.next().context("truncated GRD bits")?]
        }
        out.push(node as u8)
    }
    Ok(out)
}
fn lz(data: &[u8], n: usize) -> Result<Vec<u8>> {
    let mut c = Cursor::at(data, 12)?;
    let marker = data[8];
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let b = c.u8()?;
        if b != marker {
            out.push(b);
            continue;
        }
        let x = c.u8()?;
        if x == marker {
            out.push(x);
            continue;
        }
        let back = (x - u8::from(x > marker)) as usize;
        let count = c.u8()? as usize;
        ensure!(
            back > 0 && back <= out.len() && count <= n - out.len(),
            "GRD match range"
        );
        for _ in 0..count {
            out.push(out[out.len() - back])
        }
    }
    Ok(out)
}

#[test]
fn rle_short_tail_requires_a_complete_packet() {
    assert_eq!(rle(&[0x83, 7], 5).unwrap(), [7, 7, 7, 0, 0]);
    assert!(rle(&[0x83, 7], 4).is_err());
    assert!(rle(&[0x83, 7, 2, 1], 5).is_err());
    assert!(rle(&[0x83, 7, 0x82], 5).is_err());
}
