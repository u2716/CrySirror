// SPDX-License-Identifier: MPL-2.0
//! JPEG pictures with their opacity behind the end marker. An APP2 segment
//! `ALP` tells how it is kept and where.
use anyhow::{Context, Result, bail, ensure};
use std::io::Read;

/// Where the opacity begins and its kind.
fn tag(bytes: &[u8]) -> Option<(u8, usize)> {
    let mut at = 2;
    while let Some(head) = bytes.get(at..at + 4).filter(|head| head[0] == 0xff && head[1] != 0xda) {
        let size = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let body = bytes.get(at + 4..at + 2 + size)?;
        if head[1] == 0xe2 && body.len() >= 8 && body.starts_with(b"ALP") && body[3] & 0xf0 == 0x10 {
            return Some((body[3] & 15, u32::from_le_bytes(body[4..8].try_into().ok()?) as usize));
        }
        at += 2 + size;
    }
    None
}

/// The opacity of each pixel, if the picture has any.
pub fn opacity(bytes: &[u8], [w, h]: [u32; 2]) -> Result<Option<Vec<u8>>> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return Ok(None);
    }
    let Some((kind, at)) = tag(bytes) else { return Ok(None) };
    let data = bytes.get(at..).context("the opacity of a JPEG is missing")?;
    let count = crate::rgba_len(w, h)? / 4;
    let out = match kind {
        1 | 3 => {
            let image = crate::decode_standard(data)?;
            ensure!([image.width, image.height] == [w, h], "the opacity of a JPEG has another size");
            image.rgba.chunks_exact(4).map(|texel| texel[0]).collect()
        }
        2 => {
            let mut out = Vec::with_capacity(count);
            flate2::read::ZlibDecoder::new(data).take(count as u64).read_to_end(&mut out)?;
            out
        }
        _ => bail!("unknown JPEG opacity {kind}"),
    };
    ensure!(out.len() == count, "the opacity of a JPEG is cut short");
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ImageSurface;
    use std::io::Write;

    #[test]
    fn opacity_follows_the_picture() {
        let image = ImageSurface { width: 4, height: 2, rgba: [90, 90, 90, 255].repeat(8) };
        let plain = crate::encode_jpeg(&image, 90).unwrap();
        assert_eq!(opacity(&plain, [4, 2]).unwrap(), None);
        let mut zlib = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        zlib.write_all(&[0, 1, 2, 3, 4, 5, 6, 7]).unwrap();
        let mut bytes = plain[..2].to_vec();
        bytes.extend(b"\xff\xe2\x00\x0aALP\x12");
        bytes.extend((plain.len() as u32 + 12).to_le_bytes());
        bytes.extend(&plain[2..]);
        bytes.extend(zlib.finish().unwrap());
        assert_eq!(opacity(&bytes, [4, 2]).unwrap().unwrap(), [0, 1, 2, 3, 4, 5, 6, 7]);
    }
}
