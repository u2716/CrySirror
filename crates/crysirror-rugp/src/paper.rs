// SPDX-License-Identifier: MPL-2.0
//! Pictures that scripts write into files.
use anyhow::Result;
use crysirror_core::{
    image_processing::{ImageJob, ImageProcessState},
    path::{Mount, VfsPath},
    service::HostServices,
    state::ClientId,
};
use crysirror_runtime::classic::sheet::{Composer, Sheet};

/// The place in the storage for a file with a name. Games name places of the
/// whole disk; only the last part counts here.
fn outside(name: &str) -> String {
    let own = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let safe: String = own.chars().map(|c| if c.is_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    let stem = safe.trim_start_matches('.');
    let stem = stem.strip_suffix(".bmp").or(stem.strip_suffix(".BMP")).unwrap_or(stem);
    format!("pictures/{}.bmp", if stem.is_empty() { "picture" } else { stem })
}
/// A picture as a bitmap of 24 bits.
fn bitmap([w, h]: [u32; 2], rgba: &[u8]) -> Vec<u8> {
    let row = (w as usize * 3).div_ceil(4) * 4;
    let size = row * h as usize;
    let mut out = b"BM".to_vec();
    for n in [54 + size as u32, 0, 54, 40, w, h, 1 | 24 << 16, 0, size as u32, 2835, 2835, 0, 0] {
        out.extend(n.to_le_bytes());
    }
    for line in rgba.chunks_exact((w as usize * 4).max(1)).take(h as usize).rev() {
        let from = out.len();
        out.extend(line.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]));
        out.resize(from + row, 0);
    }
    out
}

/// Drawings on their way into a file.
pub(crate) struct Paper {
    job: ImageJob,
    path: String,
    /// Its pictures stay until it is drawn.
    _sheet: Sheet,
}
impl Paper {
    pub fn begin(h: &mut dyn HostServices, client: ClientId, sheet: &Sheet, name: &str) -> Result<Self> {
        let commands = serde_json::to_vec(&Composer::default().change(sheet))?;
        let size = sheet.size.map(|n| n.max(1) as u32);
        let job = h.begin_detached_layers_image(client, size, [i32::MAX; 2], &commands)?;
        Ok(Self { job, path: outside(name), _sheet: sheet.clone() })
    }
    /// Whether it was written, once that is known.
    pub fn poll(&mut self, h: &mut dyn HostServices, client: ClientId) -> Result<Option<bool>> {
        let image = match self.job.poll()? {
            ImageProcessState::Pending => return Ok(None),
            ImageProcessState::Failed(error) => {
                log::warn!("rUGP: a picture could not be drawn: {error}");
                return Ok(Some(false));
            }
            ImageProcessState::Ready(image) => image,
        };
        let path = VfsPath::new(Mount::Save, &self.path)?;
        let done = h.storage(client)?.write_atomic(&path, &bitmap(image.size(), &image.rgba()));
        Ok(Some(done.inspect_err(|error| log::warn!("rUGP: {}: {error}", self.path)).is_ok()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_becomes_a_bitmap() {
        let own = bitmap([2, 2], &[1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]);
        assert_eq!((own.len(), &own[..2], own[28]), (70, &b"BM"[..], 24));
        assert_eq!(own[54..62], [9, 8, 7, 12, 11, 10, 0, 0]);
        assert_eq!(outside("..\\..\\C:/shot 1.bmp"), "pictures/shot_1.bmp");
        assert_eq!(outside("../.."), "pictures/picture.bmp");
    }
}
