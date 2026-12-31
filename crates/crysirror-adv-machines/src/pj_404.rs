// SPDX-License-Identifier: MPL-2.0
//! LYRSADV graphic objects (0404). Addresses are from the 2019 executable.
//! Keep worker results and placement together: an object can be read back,
//! repositioned, masked, and written to another layer without a new asset.
#[path = "pj_404_blend.rs"]
pub(crate) mod blend;
#[path = "pj_404_text.rs"]
pub(crate) mod text;
use super::*;
use crate::{agf::Bitmap, pj_thumb};
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize)]
struct Surface {
    pixels: Bitmap,
    at: [i32; 2],
    // 454350 creates type 3, whereas 453fc0 loads type 2 textures.
    buffer: bool,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Objects(BTreeMap<i32, Surface>, #[serde(skip)] Atlas);

// 45400F loads source texels, 454092 selects a subrectangle. A file stamp
// replaces the definition's position with script XY (46003C). The player
// disallows snapshots while it owns an outstanding image decode.
#[derive(Default, Clone)]
struct Atlas {
    at: [i32; 2],
    crop: Option<[i32; 4]>,
    operation: Option<i32>,
}
impl Atlas {
    fn resolve(&mut self, script: &Script, name: String) -> Result<String> {
        *self = Self::default();
        let Some(body) = script.defs.get(&name.to_ascii_lowercase()) else {
            return Ok(name);
        };
        let mut asset = None;
        for row in body.lines().filter(|v| !v.trim().is_empty()) {
            let (key, v) = row
                .split_once('=')
                .context("malformed graphic definition")?;
            match key.trim().to_ascii_lowercase().as_str() {
                "src" => asset = Some(v.trim().to_owned()),
                "xpos" => self.at[0] = v.trim().parse()?,
                "ypos" => self.at[1] = v.trim().parse()?,
                "filepos" => {
                    let rect = v
                        .split(',')
                        .map(|v| v.trim().parse::<i32>())
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                    self.crop = Some(rect.try_into().ok().context("invalid graphic filepos")?);
                }
                _ => bail!("unsupported graphic definition field {key}"),
            }
        }
        asset.context("missing graphic asset")
    }
    fn slice(&self, image: &Bitmap) -> Result<Bitmap> {
        let Some([x, y, w, h]) = self.crop else {
            return Ok(image.clone());
        };
        ensure!(
            x >= 0
                && y >= 0
                && x as i64 + w as i64 <= image.size[0] as i64
                && y as i64 + h as i64 <= image.size[1] as i64,
            "graphic filepos outside atlas"
        );
        let mut pixels = blank([w, h])?;
        blit(&mut pixels, image, [-x, -y], Mode::All)?;
        Ok(pixels)
    }
}

#[derive(Clone, Copy)]
enum Mode {
    All,
    Alpha,
    Color,
    Blend,
    Explicit(u8),
}

fn blank([w, h]: [i32; 2]) -> Result<Bitmap> {
    ensure!(
        (1..=16384).contains(&w) && (1..=16384).contains(&h) && w * h <= 4 << 20,
        "invalid graphic dimensions {w}x{h}"
    );
    Ok(Bitmap {
        size: [w as u32, h as u32],
        rgba: vec![0; (w * h * 4) as usize].into(),
    })
}

// 454700 copies either the whole pixel, only RGB or only alpha.
// The normal stamp kernel (45B440) truncates the two products separately,
// uses 255 (4987C0) as the complement base and forces opaque alpha.
fn blit(dst: &mut Bitmap, src: &Bitmap, at: [i32; 2], mode: Mode) -> Result<()> {
    ensure!(dst.valid() && src.valid(), "invalid graphic blit");
    let start = at.map(|v| v.max(0) as usize);
    let skip = at.map(|v| v.saturating_neg().max(0) as usize);
    let extent = [0, 1].map(|i| {
        (dst.size[i] as usize)
            .saturating_sub(start[i])
            .min((src.size[i] as usize).saturating_sub(skip[i]))
    });
    if extent.contains(&0) {
        return Ok(());
    }
    let out = Arc::make_mut(&mut dst.rgba);
    for row in 0..extent[1] {
        let i = ((row + skip[1]) * src.size[0] as usize + skip[0]) * 4;
        let j = ((row + start[1]) * dst.size[0] as usize + start[0]) * 4;
        let from = &src.rgba[i..i + extent[0] * 4];
        let to = &mut out[j..j + extent[0] * 4];
        if matches!(mode, Mode::All) {
            to.copy_from_slice(from);
            continue;
        }
        for (d, s) in to.chunks_exact_mut(4).zip(from.chunks_exact(4)) {
            match mode {
                Mode::Alpha => d[3] = s[3],
                Mode::Color => d[..3].copy_from_slice(&s[..3]),
                Mode::Explicit(op) => blend::pixel(d, s, op),
                Mode::Blend => {
                    let a = (s[3] as u16 * 255) >> 8;
                    for c in 0..3 {
                        d[c] = (((s[c] as u16 * a) >> 8) + ((d[c] as u16 * (255 - a)) >> 8)) as u8;
                    }
                    d[3] = 255;
                }
                Mode::All => unreachable!(),
            }
        }
    }
    Ok(())
}

impl Objects {
    pub(crate) fn valid(&self) -> bool {
        self.0.len() <= 4096
            && self.0.iter().all(|(&id, s)| id != 0 && s.pixels.valid())
            && self
                .0
                .values()
                .map(|s| s.pixels.rgba.len() as u64)
                .sum::<u64>()
                <= 64 << 20
    }
    pub(super) fn capture_size(&self, id: i32) -> Option<[u32; 2]> {
        self.0.get(&id).map(|v| v.pixels.size)
    }
    pub(super) fn store_capture(&mut self, id: i32, image: Bitmap) -> Result<()> {
        let surface = self.0.get_mut(&id).context("lost graphic capture target")?;
        ensure!(
            image.valid() && surface.pixels.size == image.size,
            "graphic capture dimensions changed"
        );
        surface.pixels = image;
        Ok(())
    }
    pub(crate) fn contains(&self, id: i32) -> bool {
        id != 0 && self.0.contains_key(&id)
    }
    pub(crate) fn remove(&mut self, id: i32) {
        self.0.remove(&id);
    }
    fn insert(&mut self, id: i32, pixels: Bitmap, at: [i32; 2], buffer: bool) -> Result<()> {
        if id == 0 {
            return Ok(());
        }
        let mut keep = self.0.iter().filter(|(k, _)| **k != id);
        ensure!(
            pixels.valid()
                && keep.clone().count() < 4096
                && keep
                    .by_ref()
                    .map(|(_, s)| s.pixels.rgba.len())
                    .sum::<usize>()
                    + pixels.rgba.len()
                    <= 64 << 20,
            "graphic surface budget exceeded"
        );
        self.0.insert(id, Surface { pixels, at, buffer });
        Ok(())
    }
    pub(crate) fn load(&mut self, id: i32, image: Bitmap) -> Result<()> {
        let atlas = std::mem::take(&mut self.1);
        self.insert(id, atlas.slice(&image)?, atlas.at, false)
    }
    pub(crate) fn stamp(&mut self, id: i32, image: &Bitmap, at: [i32; 2]) -> Result<()> {
        let request = std::mem::take(&mut self.1);
        let src = request.slice(image)?;
        // 4549E0 queues operation 7 (460075 -> 454CB0). 440FC1
        // rejects indices outside 0..=12 after resolving the file.
        let mode = match request.operation {
            None => Mode::Blend,
            Some(op @ 0..=12) => Mode::Explicit(op as u8),
            Some(_) => return Ok(()),
        };
        if let Some(dst) = self.0.get_mut(&id) {
            blit(&mut dst.pixels, &src, at, mode)?;
        }
        Ok(())
    }
    fn combine(&mut self, dest: i32, source: i32, mode: Mode) -> Result<()> {
        let Some(src) = self.0.get(&source).cloned() else {
            return Ok(());
        };
        if let Some(dst) = self.0.get_mut(&dest) {
            blit(&mut dst.pixels, &src.pixels, src.at, mode)?;
        }
        Ok(())
    }
    // 4544E0 reads from the layer into a type 3 object and remembers
    // the source rectangle origin for the subsequent 4545F0 writeback.
    fn extract(&mut self, id: i32, image: &Bitmap, at: [i32; 2]) -> Result<()> {
        if let Some(dst) = self.0.get_mut(&id).filter(|o| o.buffer) {
            blit(
                &mut dst.pixels,
                image,
                at.map(i32::saturating_neg),
                Mode::All,
            )?;
            dst.at = at;
        }
        Ok(())
    }
    pub(crate) fn copy_to(
        &self,
        layers: &mut pj_thumb::Thumbnails,
        id: i32,
        slot: i32,
    ) -> Result<bool> {
        let (Some(src), Some(dst)) = (self.0.get(&id), layers.0.get_mut(&slot)) else {
            return Ok(false);
        };
        blit(dst, &src.pixels, src.at, Mode::All)?;
        Ok(true)
    }
    pub(crate) fn writer(&self, id: i32) -> Result<Writer> {
        Ok(Writer(
            self.0
                .get(&id)
                .filter(|o| o.buffer)
                .context("missing writable graphic")?
                .clone(),
        ))
    }
}

// 4544E0 reads the texture at +28, not the transformed display
// rectangle. Keep a private destination on the first write to an asset
// so another layer referencing the same file is never mutated.
pub(crate) enum Transfer {
    Filter {
        slot: i32,
        mode: i32,
    },
    Read {
        id: i32,
        at: [i32; 2],
        size: Option<[i32; 2]>,
    },
    Write {
        id: i32,
        slot: i32,
    },
}
impl Transfer {
    pub(crate) fn finish(&self, s: &mut State, mut image: Bitmap) -> Result<()> {
        match *self {
            Self::Filter { slot, mode } => super::picture_ops::filter(s, slot, mode, image),
            Self::Read { id, at, size: None } => s.pj.graphic.extract(id, &image, at),
            Self::Read {
                id,
                at,
                size: Some(size),
            } => {
                let mut pixels = blank(size)?;
                blit(&mut pixels, &image, at.map(i32::saturating_neg), Mode::All)?;
                s.pj.graphic.insert(id, pixels, at, true)?;
                s.pj.objects.remove(&id);
                s.put(0x40000000, id)
            }
            Self::Write { id, slot } => {
                let obj =
                    s.pj.graphic
                        .0
                        .get(&id)
                        .context("lost graphic copy source")?;
                blit(&mut image, &obj.pixels, obj.at, Mode::All)?;
                s.pj.thumbnails.set(slot, image)?;
                s.scene.pictures.remove(&slot);
                s.scene.dirty = true;
                Ok(())
            }
        }
    }
}
pub(crate) struct Writer(Surface);
impl Writer {
    // 455470 seeks to 16 + 4 * (y * thumbnail_width + x) and only
    // replaces the addressed rows. Preserve every other save slot.
    pub(crate) fn write(
        self,
        fs: &dyn ClientStorage,
        index: i32,
        dimensions: [i32; 2],
    ) -> Result<()> {
        let mut dst = pj_thumb::load(fs, index, true, dimensions)?
            .context("missing graphic backing store")?;
        ensure!(
            dst.size == dimensions.map(|v| v as u32),
            "thumbnail geometry mismatch"
        );
        blit(&mut dst, &self.0.pixels, self.0.at, Mode::All)?;
        fs.write_atomic(&pj_thumb::path(index)?, &pj_thumb::encode(&dst)?)?;
        Ok(())
    }
}

pub(super) fn dispatch(script: &Script, s: &mut State, op: u32, operands: &[u8]) -> Result<Output> {
    if matches!(
        op,
        0x04040d0b | 0x0404110b | 0x0404130c | 0x0404140b | 0x0404150c
    ) {
        return text::dispatch(script, s, op, operands);
    }
    let arg = |n: usize| value(s, word(operands, n * 4)?);
    let id = arg(0)?;
    match op {
        0x04040004 | 0x04040207 => {
            let from_layer = op == 0x04040207;
            let (at, size) = if from_layer {
                ([arg(2)?, arg(3)?], [arg(4)?, arg(5)?])
            } else {
                ([0, 0], [arg(1)?, arg(2)?])
            };
            if from_layer {
                let slot = s.pj.planes.slot(arg(1)?);
                let op = Transfer::Read {
                    id,
                    at,
                    size: Some(size),
                };
                if let Some(src) = s.pj.thumbnails.0.get(&slot).cloned() {
                    op.finish(s, src)?;
                } else if let Some(path) = s.scene.pictures.get(&slot) {
                    return Ok(Output::GraphicTransfer(path.clone(), op));
                } else {
                    s.put(0x40000000, 0)?;
                }
                return Ok(Output::Continue);
            }
            let pixels = blank(size)?;
            s.pj.graphic.insert(id, pixels, at, true)?;
            s.pj.objects.remove(&id);
            s.put(0x40000000, id)?;
        }
        0x04040e02 => {
            let present = s.pj.graphic.contains(id) || (id != 0 && s.pj.objects.contains_key(&id));
            s.put(0x40000000, i32::from(present))?;
        }
        0x04040404 | 0x04040504 => {
            let at = [arg(1)?, arg(2)?];
            if let Some(obj) = s.pj.graphic.0.get_mut(&id) {
                obj.at = if op == 0x04040404 {
                    at
                } else {
                    [0, 1].map(|i| obj.at[i].wrapping_add(at[i]))
                };
            }
        }
        0x04040603 | 0x04040703 | 0x04040803 => {
            let mode = match op {
                0x04040603 => Mode::All,
                0x04040703 => Mode::Alpha,
                _ => Mode::Color,
            };
            let source = arg(1)?;
            s.pj.graphic.combine(id, source, mode)?;
        }
        0x04040905 => {
            let slot = s.pj.planes.slot(arg(1)?);
            let at = [arg(2)?, arg(3)?];
            if !s.pj.graphic.0.get(&id).is_some_and(|o| o.buffer) {
                return Ok(Output::Continue);
            }
            if let Some(src) = s.pj.thumbnails.0.get(&slot) {
                s.pj.graphic.extract(id, src, at)?;
            } else if let Some(path) = s.scene.pictures.get(&slot) {
                return Ok(Output::GraphicTransfer(
                    path.clone(),
                    Transfer::Read { id, at, size: None },
                ));
            }
        }
        0x04040103 => {
            let name = script.file(word(operands, 4)?)?;
            let source = s.pj.graphic.1.resolve(script, name)?;
            return Ok(Output::GraphicObject(id, source));
        }
        0x04040b05 | 0x04041206 if s.pj.graphic.contains(id) => {
            let at = [arg(2)?, arg(3)?];
            // 413630 consumes an immediate FL index. Only XY and the
            // final selector use 401070 alongside the object handle.
            let operation = if op == 0x04041206 {
                Some(arg(4)?)
            } else {
                None
            };
            let name = script.file(word(operands, 4)?)?;
            let source = s.pj.graphic.1.resolve(script, name)?;
            s.pj.graphic.1.operation = operation;
            return Ok(Output::GraphicStamp(id, source, at[0], at[1]));
        }
        0x04041003 if s.pj.graphic.0.get(&id).is_some_and(|o| o.buffer) => {
            return Ok(Output::GraphicWrite(id, arg(1)?));
        }
        // The native lookup handles missing objects and type 2 write requests
        // by returning to the interpreter without changing RET.
        0x04040b05 | 0x04041206 | 0x04041003 => {}
        _ => bail!("unsupported graphic opcode {op:#x}"),
    }
    Ok(Output::Continue)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::{Error, Result as IoResult};
    use std::sync::Mutex;

    fn script(ops: &[u32]) -> (Script, State) {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(ops.iter().flat_map(|n| n.to_le_bytes()));
        let mut files = b"PJADV_FL0001\x01\0\0\0button".to_vec();
        files.resize(48, 0);
        (
            Script::new(code, vec![], files).unwrap(),
            State {
                pc: 32,
                ..Default::default()
            },
        )
    }
    fn row(data: &[u8]) -> Bitmap {
        Bitmap {
            size: [(data.len() / 4) as u32, 1],
            rgba: data.into(),
        }
    }

    #[test]
    fn existence_and_positioned_channel_copies() -> Result<()> {
        let (p, mut s) = script(&[
            0x04040004, 1, 3, 1, 0x04040e02, 1, 0x04040404, 2, 2, 0, 0x04040504, 2, 0x0fffffff, 0,
            0x04040603, 1, 2, 0x04040703, 1, 3, 0x04040803, 1, 3, 0x04040302, 1, 0x04040e02, 1,
        ]);
        s.pj.graphic.load(2, row(&[20, 30, 40, 50]))?;
        s.pj.graphic.load(3, row(&[10, 30, 50, 70, 2, 4, 6, 8]))?;
        for _ in 0..5 {
            p.step(&mut s)?;
        }
        assert_eq!(s.ints[&0x40000000], 1);
        assert_eq!(
            &*s.pj.graphic.0[&1].pixels.rgba,
            &[0, 0, 0, 0, 20, 30, 40, 50, 0, 0, 0, 0]
        );
        p.step(&mut s)?;
        assert_eq!(
            &s.pj.graphic.0[&1].pixels.rgba[..8],
            &[0, 0, 0, 70, 20, 30, 40, 8]
        );
        s.pj.graphic.load(3, row(&[1, 2, 3, 4]))?;
        p.step(&mut s)?;
        assert_eq!(
            &s.pj.graphic.0[&1].pixels.rgba[..8],
            &[1, 2, 3, 70, 20, 30, 40, 8]
        );
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert_eq!(s.ints[&0x40000000], 0);
        Ok(())
    }

    #[test]
    fn stamp_resolves_filename_and_truncates_each_mmx_term() -> Result<()> {
        let (p, mut s) = script(&[0x04040004, 1, 2, 1, 0x04040b05, 1, 1, 0x200003b9, 0]);
        s.put(0x200003b9, 1)?;
        p.step(&mut s)?;
        let Output::GraphicStamp(id, name, x, y) = p.step(&mut s)? else {
            panic!("missing stamp")
        };
        assert_eq!(name, "button");
        let src = row(&[255, 64, 16, 128, 50, 60, 70, 0]);
        s.pj.graphic.stamp(id, &src, [x, y])?;
        assert_eq!(
            &*s.pj.graphic.0[&1].pixels.rgba,
            &[0, 0, 0, 0, 126, 31, 7, 255]
        );
        s.pj.graphic.stamp(id, &src, [x, y])?;
        assert_eq!(&s.pj.graphic.0[&1].pixels.rgba[4..], &[189, 46, 10, 255]);
        Ok(())
    }

    #[derive(Default)]
    struct Memory(Mutex<BTreeMap<VfsPath, Vec<u8>>>);
    impl ClientStorage for Memory {
        fn read(&self, path: &VfsPath) -> IoResult<Vec<u8>> {
            self.0
                .lock()
                .unwrap()
                .get(path)
                .cloned()
                .ok_or(Error::NotFound)
        }
        fn write_atomic(&self, path: &VfsPath, data: &[u8]) -> IoResult<()> {
            assert_eq!(path.mount(), Mount::Save);
            self.0.lock().unwrap().insert(path.clone(), data.to_vec());
            Ok(())
        }
        fn list(&self, mount: Mount, dir: &str) -> IoResult<Vec<String>> {
            assert_eq!(mount, Mount::Save);
            assert!(dir.is_empty());
            Ok(self
                .0
                .lock()
                .unwrap()
                .keys()
                .map(|p| p.relative().to_owned())
                .collect())
        }
        fn remove(&self, path: &VfsPath) -> IoResult<()> {
            self.0.lock().unwrap().remove(path);
            Ok(())
        }
    }

    #[test]
    fn layer_readback_extracts_untransformed_texels_and_copies_on_write() -> Result<()> {
        let (p, mut s) = script(&[0x04040207, 4, 300, 1, 0, 1, 1, 0x04040404, 4, 0, 0]);
        for k in [300, 301] {
            s.scene.pictures.insert(k, "atlas.tga".into());
            s.scene.set_sprite(k, 100, 200);
        }
        let Output::GraphicTransfer(path, op) = p.step(&mut s)? else {
            panic!()
        };
        assert_eq!(path, "atlas.tga");
        let atlas = row(&[1, 2, 3, 4, 5, 6, 7, 8]);
        op.finish(&mut s, atlas.clone())?;
        assert_eq!(s.ints[&0x40000000], 4);
        p.step(&mut s)?;
        Transfer::Write { id: 4, slot: 300 }.finish(&mut s, atlas.clone())?;
        assert_eq!(&*s.pj.thumbnails.0[&300].rgba, &[5, 6, 7, 8, 5, 6, 7, 8]);
        assert_eq!(&*atlas.rgba, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(s.scene.pictures[&301], "atlas.tga");
        assert_eq!(s.scene.sprites[&300].pose[0], 100);
        assert!(!s.scene.pictures.contains_key(&300));
        Ok(())
    }
    #[test]
    fn readback_then_write_preserves_adjacent_thumbnail_cells() -> Result<()> {
        let (p, mut s) = script(&[
            0x04040207, 4, 2012, 0, 0, 1, 1, 0x04040905, 4, 2012, 1, 0, 0x04041003, 4, 10,
        ]);
        let fs = Memory::default();
        let orig = row(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        s.pj.thumbnails.set(2012, orig.clone())?;
        s.pj.thumbnails.set(2013, blank([3, 1])?)?;
        fs.write_atomic(&pj_thumb::path(10)?, &pj_thumb::encode(&orig)?)?;
        p.step(&mut s)?;
        assert_eq!(&*s.pj.graphic.0[&4].pixels.rgba, &[1, 2, 3, 4]);
        p.step(&mut s)?;
        assert!(s.pj.graphic.copy_to(&mut s.pj.thumbnails, 4, 2013)?);
        assert_eq!(
            &*s.pj.thumbnails.0[&2013].rgba,
            &[0, 0, 0, 0, 5, 6, 7, 8, 0, 0, 0, 0]
        );
        s.pj.graphic.stamp(4, &row(&[255, 128, 64, 255]), [0, 0])?;
        let Output::GraphicWrite(id, index) = p.step(&mut s)? else {
            panic!("missing write")
        };
        s.pj.graphic.writer(id)?.write(&fs, index, [3, 1])?;
        let dst = pj_thumb::load(&fs, 10, false, [3, 1])?.unwrap();
        assert_eq!(&*dst.rgba, &[1, 2, 3, 4, 253, 127, 63, 255, 9, 10, 11, 12]);
        assert_eq!(s.ints[&0x40000000], 4);
        Ok(())
    }
    #[test]
    fn atlas_origin_is_overridden_only_for_stamp() -> Result<()> {
        let (mut p, mut s) = script(&[0x04040103, 3, 1, 0x04040b05, 3, 1, 0, 0]);
        p.defs.insert(
            "button".into(),
            "src=sheet.epa\nxpos=5\nypos=7\nfilepos=1,0,1,1".into(),
        );
        let Output::GraphicObject(id, path) = p.step(&mut s)? else {
            panic!("load expected")
        };
        assert_eq!(path, "sheet.epa");
        let image = row(&[0, 0, 0, 0, 255, 0, 0, 255]);
        s.pj.graphic.load(id, image.clone())?;
        assert_eq!(s.pj.graphic.0[&3].at, [5, 7]);
        assert_eq!(s.pj.graphic.0[&3].pixels.size, [1, 1]);
        let Output::GraphicStamp(id, _, x, y) = p.step(&mut s)? else {
            panic!("stamp expected")
        };
        s.pj.graphic.stamp(id, &image, [x, y])?;
        assert_eq!(&*s.pj.graphic.0[&3].pixels.rgba, &[253, 0, 0, 255]);
        Ok(())
    }
    #[test]
    fn bad_dimensions_and_clipped_origins_do_not_wrap() -> Result<()> {
        assert!(blank([i32::MAX, 2]).is_err());
        assert!(blank([0, 1]).is_err());
        let mut dst = blank([1, 1])?;
        let src = row(&[1, 2, 3, 4, 5, 6, 7, 8]);
        blit(&mut dst, &src, [-1, 0], Mode::All)?;
        blit(&mut dst, &src, [i32::MIN, 0], Mode::All)?;
        assert_eq!(&*dst.rgba, &[5, 6, 7, 8]);
        Ok(())
    }

    #[test]
    fn explicit_file_operation_is_resolved_once_and_does_not_leak() -> Result<()> {
        let (mut p, mut s) = script(&[
            0x04040004, 1, 2, 1, 0x04041206, 1, 1, 0x20000001, 0, 0x20000002, 0x04041206, 1, 1, 1,
            0, 13, 0x04040b05, 1, 1, 0, 0,
        ]);
        p.defs
            .insert("button".into(), "src=atlas.epa\nfilepos=1,0,1,1".into());
        s.put(0x20000001, 1)?;
        s.put(0x20000002, 9)?;
        p.step(&mut s)?;
        for (i, want) in [
            [0, 0, 0, 0, 255, 64, 16, 128],
            [0, 0, 0, 0, 255, 64, 16, 128],
            [126, 31, 7, 255, 255, 64, 16, 128],
        ]
        .into_iter()
        .enumerate()
        {
            let Output::GraphicStamp(id, asset, x, y) = p.step(&mut s)? else {
                panic!("missing stamp")
            };
            assert_eq!(asset, "atlas.epa");
            s.put(0x20000002, 4)?;
            let src = if i == 1 {
                row(&[1, 2, 3, 4, 2, 4, 6, 8])
            } else {
                row(&[1, 2, 3, 4, 255, 64, 16, 128])
            };
            s.pj.graphic.stamp(id, &src, [x, y])?;
            assert_eq!(s.pj.graphic.0[&id].pixels.rgba.as_ref(), &want);
        }
        assert_eq!(s.ints[&0x40000000], 1);
        Ok(())
    }
}
