// SPDX-License-Identifier: MPL-2.0
//! PJADV thumb000.gra files. Keep decoded surfaces in the VM, never host lease IDs.
use super::*;
use crate::agf::Bitmap;
use std::collections::BTreeMap;

const PIXELS: u32 = 4 << 20;
const TOTAL: usize = 32 << 20;

pub(crate) fn path(index: i32) -> Result<VfsPath> {
    ensure!(
        (0..=999).contains(&index),
        "invalid thumbnail number {index}"
    );
    Ok(VfsPath::new(Mount::Save, &format!("thumb{index:03}.gra"))?)
}

fn length([w, h]: [u32; 2]) -> Result<usize> {
    ensure!(
        (1..=16384).contains(&w) && (1..=16384).contains(&h) && w * h <= PIXELS,
        "invalid thumbnail dimensions {w}x{h}"
    );
    Ok((w * h * 4) as usize)
}

pub(crate) fn encode(image: &Bitmap) -> Result<Vec<u8>> {
    let size = length(image.size)?;
    ensure!(size == image.rgba.len(), "invalid thumbnail pixels");
    let mut out = Vec::with_capacity(16 + size);
    out.extend_from_slice(b"THUM\0\0\0\0");
    for n in image.size {
        out.extend_from_slice(&n.to_le_bytes());
    }
    out.extend_from_slice(&image.rgba);
    crysirror_image::swap_red_blue(&mut out[16..])?;
    Ok(out)
}

fn decode(data: &[u8]) -> Result<Bitmap> {
    ensure!(data.starts_with(b"THUM"), "missing THUM header");
    let size = [word(data, 8)?, word(data, 12)?];
    ensure!(data.len() == 16 + length(size)?, "invalid THUM byte count");
    let mut rgba = data[16..].to_vec();
    crysirror_image::swap_red_blue(&mut rgba)?;
    Ok(Bitmap {
        size,
        rgba: rgba.into(),
    })
}

fn missing(blank: bool, dimensions: [i32; 2]) -> Result<Option<Bitmap>> {
    if !blank {
        return Ok(None);
    }
    let size = dimensions.map(|v| v as u32);
    Ok(Some(Bitmap {
        size,
        rgba: vec![0; length(size)?].into(),
    }))
}

pub(crate) fn load(
    fs: &dyn ClientStorage,
    index: i32,
    blank: bool,
    dimensions: [i32; 2],
) -> Result<Option<Bitmap>> {
    let path = path(index)?;
    let raw = match fs.open_read(&path) {
        Ok(src) => read_all(src.as_ref(), 16 + u64::from(PIXELS) * 4)?,
        Err(crysirror_core::Error::NotFound) => return missing(blank, dimensions),
        Err(crysirror_core::Error::Unsupported(_)) => match fs.read(&path) {
            Ok(v) => v,
            Err(crysirror_core::Error::NotFound) => return missing(blank, dimensions),
            Err(e) => return Err(e.into()),
        },
        Err(e) => return Err(e.into()),
    };
    Ok(Some(decode(&raw)?))
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Thumbnails(pub BTreeMap<i32, Bitmap>);
impl Thumbnails {
    pub fn valid(&self) -> bool {
        self.0.len() <= 511
            && self.0.iter().all(|(&slot, image)| {
                (1..=65535).contains(&slot) && image.valid() && length(image.size).is_ok()
            })
            && self.0.values().map(|v| v.rgba.len() as u64).sum::<u64>() <= TOTAL as u64
    }
    pub fn set(&mut self, slot: i32, image: Bitmap) -> Result<()> {
        ensure!(
            (1..=65535).contains(&slot) && image.valid() && length(image.size).is_ok(),
            "invalid thumbnail layer"
        );
        let keep = self.0.iter().filter(|(k, _)| **k != slot);
        ensure!(
            keep.clone().count() < 511
                && keep.map(|(_, im)| im.rgba.len()).sum::<usize>() + image.rgba.len() <= TOTAL,
            "thumbnail layer budget exceeded"
        );
        self.0.insert(slot, image);
        Ok(())
    }
}

// 4545F0 copies rows into the destination without stretching or alpha blending.
pub(crate) fn copy(mut dst: Bitmap, src: &Bitmap) -> Result<Bitmap> {
    ensure!(
        dst.valid() && src.valid(),
        "invalid surface for thumbnail copy"
    );
    let stride = dst.size[0] as usize * 4;
    let src_stride = src.size[0] as usize * 4;
    let n = stride.min(src_stride);
    for (out, input) in Arc::make_mut(&mut dst.rgba)
        .chunks_exact_mut(stride)
        .zip(src.rgba.chunks_exact(src_stride))
    {
        out[..n].copy_from_slice(&input[..n]);
    }
    Ok(dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thum_header_rows_clipping_and_opacity() {
        let dst = missing(true, [2, 2]).unwrap().unwrap();
        let src = Bitmap {
            size: [3, 1],
            rgba: Arc::from([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]),
        };
        let out = copy(dst, &src).unwrap();
        let bytes = encode(&out).unwrap();
        assert_eq!(&bytes[..16], b"THUM\0\0\0\0\x02\0\0\0\x02\0\0\0");
        assert_eq!(
            &bytes[16..],
            &[3, 2, 1, 4, 7, 6, 5, 8, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(decode(&bytes).unwrap().rgba, out.rgba);
        assert!(decode(&bytes[..31]).is_err());
        assert!(decode(&[0; 16]).is_err());
    }
    #[test]
    fn thum_missing_probe_has_no_surface_or_path_escape() {
        assert!(missing(false, [0, 0]).unwrap().is_none());
        assert!(missing(true, [-1, 5]).is_err());
        assert!(missing(true, [16384, 16384]).is_err());
        assert!(path(-1).is_err() && path(1000).is_err());
        assert_eq!(path(10).unwrap().relative(), "thumb010.gra");
    }
}
