// SPDX-License-Identifier: MPL-2.0
//! Read embedded bitmap data only. Never activate an OLE server, follow
//! embedded paths, or pass native commands to the operating system.
use super::*;
use std::io::{Cursor, Read};

pub fn extract(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut storage = cfb::CompoundFile::open(Cursor::new(bytes))?;
    let mut stream = storage
        .open_stream("/\u{1}Ole10Native")
        .context("no embedded OLE native bitmap")?;
    let mut size = [0; 4];
    stream.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    ensure!(
        size <= bytes.len() && size + 4 <= stream.len() as usize,
        "invalid native OLE size"
    );
    let mut bmp = vec![0; size];
    stream.read_exact(&mut bmp)?;
    dimensions(&bmp)?;
    Ok(bmp)
}

pub fn dimensions(bmp: &[u8]) -> Result<[u32; 2]> {
    ensure!(
        bmp.len() >= 54 && bmp.starts_with(b"BM"),
        "unsupported OLE native format"
    );
    let get = |p| u32::from_le_bytes(bmp[p..p + 4].try_into().unwrap());
    let [w, h] = [get(18), get(22).cast_signed().unsigned_abs()];
    ensure!(
        get(14) == 40
            && get(30) == 0
            && get(2) as usize <= bmp.len()
            && (1..=4096).contains(&w)
            && (1..=4096).contains(&h)
            && w * h <= 8_388_608,
        "unsupported OLE BMP header"
    );
    Ok([w, h])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_non_bitmap_and_unbounded_dimensions() {
        assert!(extract(&[0; 128]).is_err());
        assert!(dimensions(&[0; 54]).is_err());
        let mut b = [0; 54];
        b[..2].copy_from_slice(b"BM");
        b[14] = 40;
        b[18] = 1;
        b[22..26].copy_from_slice(&i32::MIN.to_le_bytes());
        assert!(dimensions(&b).is_err());
    }
}
