// SPDX-License-Identifier: MPL-2.0
//! AGE ACGF (including the older zero signature), distinct from Aoi AGF.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Bitmap {
    pub size: [u32; 2],
    pub rgba: Arc<[u8]>,
}
// 3.37C gfx+0xfd0: the picture is opaque in DirectDraw. Its independent
// ACIF plane is consumed only by the alpha-aware copies and crossfades.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Plane {
    size: [u32; 2],
    alpha: Arc<[u8]>,
}
impl Plane {
    // Called only after decode() has validated the header and alpha length.
    pub(crate) fn extract(file: &[u8], image: &mut Bitmap) -> Option<Self> {
        if file.starts_with(b"BM") || word(file, 4).ok() != Some(2) {
            return None;
        }
        let mut alpha = Vec::with_capacity(image.rgba.len() / 4);
        for pixel in Arc::make_mut(&mut image.rgba).chunks_exact_mut(4) {
            alpha.push(std::mem::replace(&mut pixel[3], 255));
        }
        Some(Self {
            size: image.size,
            alpha: alpha.into(),
        })
    }
    pub(crate) fn pixels(&self, size: [u32; 2]) -> Option<&[u8]> {
        (self.size == size && self.alpha.len() as u64 == u64::from(size[0]) * u64::from(size[1]))
            .then_some(&self.alpha)
    }
}

fn section<'a>(b: &mut &'a [u8], limit: usize) -> Result<std::borrow::Cow<'a, [u8]>> {
    let size = word(b, 0)? as usize;
    let stored = word(b, 8)? as usize;
    ensure!(
        size > 0 && size <= limit && stored > 0 && stored <= b.len() - 12,
        "invalid AGF section"
    );
    let (bytes, next) = b[12..].split_at(stored);
    *b = next;
    if size == stored {
        return Ok(bytes.into());
    }
    Ok(crysirror_resource::lzss::decompress_exact_12_4(bytes, size)?.into())
}
pub(crate) fn decode(b: &[u8]) -> Result<Bitmap> {
    // gfx_surface_decode_and_create probes the header, not the extension.
    // Some .AGF resources (e.g. SYS3087 INOKI) are ordinary BMP files.
    if b.starts_with(b"BM") {
        let at = if word(b, 14)? == 12 { 24 } else { 28 };
        let depth = u16::from_le_bytes(b.get(at..at + 2).context("short AGE BMP")?.try_into()?);
        ensure!(
            matches!(depth, 1 | 4 | 8 | 24 | 32),
            "unsupported AGE BMP depth {depth}"
        );
        let image = crysirror_image::decode_standard(b)?;
        image.validate()?;
        let bitmap = Bitmap {
            size: [image.width, image.height],
            rgba: image.rgba.into(),
        };
        ensure!(bitmap.valid(), "AGE BMP dimensions");
        return Ok(bitmap);
    }
    ensure!(
        matches!(word(b, 4)?, 1 | 2) && word(b, 8)? == 0,
        "not an AGE bitmap"
    );
    let mut data = b.get(12..).context("short ACGF header")?;
    let info = section(&mut data, 65536)?;
    let (w, h) = (word(&info, 20)? as usize, word(&info, 24)? as usize);
    ensure!(
        (1..=16384).contains(&w) && (1..=16384).contains(&h) && w * h <= 16 << 20,
        "AGF dimensions"
    );
    let bits = (word(&info, 28)? >> 16) as usize;
    ensure!(
        matches!(bits, 1 | 4 | 8 | 24 | 32),
        "unsupported AGF depth {bits}"
    );
    let pitch = (w * bits).div_ceil(32) * 4;
    let pixels = section(&mut data, MAX_FILE as usize)?;
    ensure!(pitch * h <= pixels.len(), "truncated AGF raster");
    let alpha = if word(b, 4)? == 2 {
        ensure!(
            data.starts_with(b"ACIF")
                && word(data, 8)? == 0
                && word(data, 4)? == 2
                && word(data, 16)? as usize == w
                && word(data, 20)? as usize == h,
            "AGF alpha format mismatch"
        );
        data = &data[24..];
        let mask = section(&mut data, w * h)?;
        ensure!(mask.len() == w * h, "short AGF mask");
        Some(mask)
    } else {
        None
    };
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &pixels[(h - 1 - y) * pitch..];
        for x in 0..w {
            let c = if bits <= 8 {
                let k =
                    (row[x * bits / 8] as usize >> (8 - bits - x * bits % 8)) & ((1 << bits) - 1);
                info.get(56 + k * 4..59 + k * 4)
                    .context("AGF palette index")?
            } else {
                &row[x * (bits / 8)..]
            };
            rgba.extend_from_slice(&[
                c[2],
                c[1],
                c[0],
                alpha.as_ref().map_or(255, |a| a[y * w + x]),
            ]);
        }
    }
    Ok(Bitmap {
        size: [w as u32, h as u32],
        rgba: rgba.into(),
    })
}

impl Bitmap {
    pub fn fill(&mut self, [x, y, width, height, rgb]: [i32; 5], edge: Option<u32>) {
        let [w, h] = self.size.map(|n| n as i32);
        let (left, top) = (x.max(0), y.max(0));
        let (right, bottom) = (x.wrapping_add(width).min(w), y.wrapping_add(height).min(h));
        if right <= left || bottom <= top {
            return;
        }
        let [alpha, r, g, b] = rgb.to_be_bytes();
        let pixels = Arc::make_mut(&mut self.rgba);
        // Keep the backing image contiguous for the host upload. Each
        // mode-1 tile clips independently, including partial edge tiles.
        let step = edge.unwrap_or(w.max(h) as u32).clamp(1, 16384) as i32;
        for ty in (top / step * step..bottom).step_by(step as usize) {
            for tx in (left / step * step..right).step_by(step as usize) {
                for row in top.max(ty)..bottom.min(ty + step) {
                    let a = 4 * (row * w + left.max(tx)) as usize;
                    let end = 4 * (row * w + right.min(tx + step)) as usize;
                    for px in pixels[a..end].chunks_exact_mut(4) {
                        px.copy_from_slice(&[r, g, b, alpha]);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Blend {
    Tint(u32, i32),
    Pair(u32, i32, bool),
}
#[derive(Default, Clone, Copy)]
pub(crate) struct Copy {
    pub blend: Option<Blend>,
    pub source: u32,
    pub destination: u32,
    pub src: [i32; 4],
    pub dst: [i32; 4],
    pub opaque: bool,
    pub alpha: bool,
    // SYS3's 32-bit MMX workers (not SYS3087 DirectDraw).
    pub mmx: bool,
    pub physical_only: bool,
    pub mirror: i32,
    pub present: bool,
    // SYS3087 DirectDraw stretching only: both endpoints in video RAM?
    pub video_copy: Option<bool>,
}

pub fn intersect(r: [i32; 4], clip: [i32; 4]) -> [i32; 4] {
    let [x, y, w, h] = r;
    let [l, t, cw, ch] = clip;
    let x0 = x.max(l);
    let y0 = y.max(t);
    [
        x0,
        y0,
        x.saturating_add(w)
            .min(l.saturating_add(cw))
            .saturating_sub(x0)
            .max(0),
        y.saturating_add(h)
            .min(t.saturating_add(ch))
            .saturating_sub(y0)
            .max(0),
    ]
}
impl Bitmap {
    pub fn bounds(&self) -> [i32; 4] {
        [0, 0, self.size[0] as i32, self.size[1] as i32]
    }
    pub fn valid(&self) -> bool {
        let [w, h] = self.size;
        w > 0
            && h > 0
            && w <= 16384
            && h <= 16384
            && w * h <= 16 << 20
            && self.rgba.len() == (w * h * 4) as usize
    }
    pub fn blit(&mut self, src: &Self, other: Option<&Self>, b: Copy, age: &crate::age::Display) {
        self.blit_with_mask(src, other, b, age, None);
    }
    fn blit_with_mask(
        &mut self,
        src: &Self,
        other: Option<&Self>,
        b: Copy,
        age: &crate::age::Display,
        mask: Option<&[u8]>,
    ) {
        let [sx, sy, sw, sh] = b.src;
        let [dx, dy, dw, dh] = b.dst;
        let alpha_plane = if b.mmx {
            age.picture_alpha(b.source, src.size)
        } else {
            None
        };
        if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 {
            return;
        }
        // The uncut workers refuse a crossing, even a one-pixel
        // overrun. Test before making the destination writable.
        if b.physical_only
            && (intersect(b.src, src.bounds()) != b.src || intersect(b.dst, self.bounds()) != b.dst)
        {
            eprintln!("AGE: skipped picture operation outside surface bounds");
            return;
        }
        let clip = |slot, rect| {
            if b.physical_only || b.mmx && b.mirror != 0 {
                rect
            } else {
                age.clips.get(&slot).map_or(rect, |&c| intersect(rect, c))
            }
        };
        // 42d130 clips the three rectangles together. The destination's
        // right and bottom limits come from the first source extent. A
        // crop translates both reads; it never resamples the remaining row.
        let paired = b.mmx && matches!(b.blend, Some(Blend::Pair(..)));
        let dest = if paired {
            [dx, dy, sw.min(dw), sh.min(dh)]
        } else {
            b.dst
        };
        let [x, y, w, h] = intersect(dest, clip(b.destination, self.bounds()));
        let [l, t, r, u] = clip(b.source, src.bounds());
        if b.mmx
            && let Some(Blend::Tint(color, level)) = b.blend
        {
            // 3.37C 435370 clips each rectangle independently. 431dd0
            // starts at the clipped source corner and uses the destination
            // extent. Keep all host reads inside the physical source.
            let [left, top, cw, ch] = intersect(b.src, [l, t, r, u]);
            if !(0..=16).contains(&level) || cw == 0 || ch == 0 || w == 0 || h == 0 {
                return;
            }
            if w > src.size[0] as i32 - left || h > src.size[1] as i32 - top {
                eprintln!("AGE: skipped colour blend outside physical source bounds");
                return;
            }
            let [_, red, green, blue] = color.to_be_bytes();
            let tint = [red, green, blue].map(|c| (i32::from(c) * level) >> 4);
            let pixels = Arc::make_mut(&mut self.rgba);
            for j in 0..h {
                for i in 0..w {
                    let from =
                        4 * ((top + j) as usize * src.size[0] as usize + (left + i) as usize);
                    let to = 4 * ((y + j) as usize * self.size[0] as usize + (x + i) as usize);
                    let p = &src.rgba[from..from + 3];
                    if p == [0, 255, 0] {
                        pixels[to + 2] = 0;
                    } else {
                        for k in 0..3 {
                            pixels[to + k] =
                                (((i32::from(p[k]) * (16 - level)) >> 4) + tint[k]) as u8;
                        }
                        pixels[to + 3] = 255;
                    }
                }
            }
            return;
        }
        let [_, kr, kg, kb] = age
            .keys
            .get(&b.source)
            .copied()
            .unwrap_or(0xff00)
            .to_be_bytes();
        let second = match (b.blend, other) {
            (Some(Blend::Pair(k, _, _)), Some(img)) => Some((img, clip(k, img.bounds()))),
            _ => None,
        };
        let pixels = Arc::make_mut(&mut self.rgba);
        for j in y..y + h {
            // DirectDraw 4152d0 counts from the mirrored destination edge
            // *before* the integer division, including for fractional scales.
            let mut row = i64::from(j) - i64::from(dy);
            if b.mirror != 0 && b.mirror != 1 {
                row = i64::from(dh) - 1 - row;
            }
            let v = if paired {
                row
            } else {
                sample(row, sh, dh, false, b.video_copy)
            } + i64::from(sy);
            if v < t as i64 || v >= t as i64 + u as i64 {
                continue;
            }
            for i in x..x + w {
                let mut col = i64::from(i) - i64::from(dx);
                if b.mirror == 1 {
                    col = i64::from(dw) - 1 - col;
                }
                let z = if paired {
                    col
                } else {
                    sample(col, sw, dw, true, b.video_copy)
                } + i64::from(sx);
                if z < l as i64 || z >= l as i64 + r as i64 {
                    continue;
                }
                let from = (v as usize * src.size[0] as usize + z as usize) * 4;
                let to = (j as usize * self.size[0] as usize + i as usize) * 4;
                let s = &src.rgba[from..from + 4];
                if !b.opaque && s[..3] == [kr, kg, kb] {
                    continue;
                }
                let dst = &mut pixels[to..to + 4];
                if let Some(blend) = b.blend {
                    let green = s[..3] == [0, 255, 0];
                    let (color, level, add) = match blend {
                        Blend::Tint(color, v) => {
                            let [_, r, g, b] = color.to_be_bytes();
                            ([r, g, b], if green { 0 } else { v }, false)
                        }
                        Blend::Pair(_, v, add) => {
                            let Some((other, [a, b, w, h])) = second else {
                                continue;
                            };
                            if i < a || j < b || i >= a + w || j >= b + h {
                                continue;
                            }
                            let pos = 4 * (j as usize * other.size[0] as usize + i as usize);
                            let p = &other.rgba[pos..];
                            ([p[0], p[1], p[2]], v, add)
                        }
                    };
                    if !(0..=16).contains(&level) {
                        continue;
                    }
                    for k in 0..3 {
                        let (a, c) = (s[k] as i32, color[k] as i32);
                        dst[k] = if add {
                            (c + if green { 0 } else { (a * level) >> 4 }).min(255) as u8
                        } else if matches!(blend, Blend::Pair(..)) {
                            // 3.37C 0x42d6f0/0x42e460. The separate mask
                            // replaces rather than multiplies picture alpha.
                            let alpha = match mask.or(alpha_plane) {
                                Some(m) => m[from / 4],
                                // Without ACIF the MMX worker (432930) keys
                                // pure green, ignoring the slot's 0x16 key.
                                None if b.mmx && green => 0,
                                None if b.mmx => 255,
                                None => s[3],
                            };
                            let weight = if alpha == 255 { 256 } else { i32::from(alpha) };
                            let weight = weight * (16 - level) / 16;
                            ((a * weight + c * (256 - weight)) >> 8) as u8
                        } else {
                            ((a * (16 - level) + c * level) >> 4) as u8
                        };
                    }
                    dst[3] = 255;
                    continue;
                }
                if b.mmx && b.alpha {
                    // 42d6f0: unlike keyed copies, green is a real colour.
                    let alpha = alpha_plane.map_or(255, |plane| plane[from / 4]);
                    let a = if alpha == 255 { 256 } else { u32::from(alpha) };
                    if a != 0 {
                        for k in 0..3 {
                            dst[k] =
                                ((u32::from(s[k]) * a + u32::from(dst[k]) * (256 - a)) >> 8) as u8;
                        }
                        dst[3] = 255;
                    }
                    continue;
                }
                let alpha = if b.alpha { s[3] as u32 } else { 255 };
                for k in 0..3 {
                    dst[k] =
                        ((s[k] as u32 * alpha + dst[k] as u32 * (255 - alpha) + 127) / 255) as u8;
                }
                dst[3] = (alpha + (dst[3] as u32 * (255 - alpha) + 127) / 255) as u8;
            }
        }
    }
}

// SYS3087 0x0b uses DirectDraw's system-memory sampling for either system
// endpoint. Video-to-video shrinking takes the pixel under the centre.
// Enlarging in video RAM is device-specific, use the same centre convention.
fn sample(i: i64, s: i32, d: i32, horizontal: bool, video: Option<bool>) -> i64 {
    let (s, d) = (i64::from(s), i64::from(d));
    match video {
        None => i * s / d,
        Some(false) if s > d => (2 * i * s + d) / (2 * d) + s / (2 * d),
        Some(false) if horizontal => ((2 * i + 1) * s - 1) / (2 * d),
        Some(_) => (2 * i + 1) * s / (2 * d),
    }
}

// 3.37C 414050 keeps ten ACIs by resource id in the game context. Scope
// this to one player; bound the resident decoded planes independently.
const MASK_COUNT: usize = 10;
const MASK_BYTES: usize = 32 << 20;
#[derive(Default)]
pub(crate) struct Masks(std::sync::Mutex<std::collections::VecDeque<(u32, Arc<Mask>)>>);
impl Masks {
    pub(crate) fn get(
        &self,
        file: u32,
        read: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<Arc<Mask>> {
        let lock = || {
            self.0
                .lock()
                .map_err(|_| anyhow::anyhow!("AGE mask cache poisoned"))
        };
        if let Some((_, m)) = lock()?.iter().find(|(id, _)| *id == file) {
            return Ok(m.clone());
        }
        let mask = Arc::new(Mask::decode(&read()?)?);
        let mut entries = lock()?;
        if let Some((_, m)) = entries.iter().find(|(id, _)| *id == file) {
            return Ok(m.clone());
        }
        let mut bytes = mask.data.len() + entries.iter().map(|(_, m)| m.data.len()).sum::<usize>();
        while entries.len() >= MASK_COUNT || bytes > MASK_BYTES {
            let (_, old) = entries
                .pop_front()
                .context("AGE mask exceeds cache budget")?;
            bytes -= old.data.len();
        }
        entries.push_back((file, mask.clone()));
        Ok(mask)
    }
}
pub(crate) struct Mask {
    kind: u32,
    size: [u32; 2],
    data: Box<[u8]>,
}
impl Mask {
    fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.starts_with(b"ACIF") && word(bytes, 8)? == 0,
            "invalid ACI header"
        );
        let kind = word(bytes, 4)?;
        ensure!(matches!(kind, 1 | 2), "unsupported ACI type {kind}");
        let size = [word(bytes, 16)?, word(bytes, 20)?];
        ensure!(
            size.iter().all(|v| (1..=16384).contains(v)) && size[0] * size[1] <= 16 << 20,
            "invalid ACI dimensions"
        );
        let mut body = &bytes[24..];
        let data = section(&mut body, 16 << 20)?;
        if kind == 1 {
            ensure!(data.iter().all(|&c| c <= 16), "ACI level exceeds 16");
        }
        Ok(Self {
            kind,
            size,
            data: data.into_owned().into_boxed_slice(),
        })
    }
    pub(crate) fn blend(
        &self,
        first: &Bitmap,
        second: &Bitmap,
        mut destination: Bitmap,
        b: Copy,
        clips: std::collections::BTreeMap<u32, [i32; 4]>,
    ) -> Result<Option<crate::age::filter::Write>> {
        ensure!(
            first.valid() && second.valid() && destination.valid(),
            "invalid ACI blend inputs"
        );
        ensure!(
            matches!(b.blend, Some(Blend::Pair(_, 0, false))),
            "invalid ACI blend operation"
        );
        if self.size != first.size {
            eprintln!(
                "AGE ComEfCA: mask {:?} does not match surface {:?}",
                self.size, first.size
            );
            return Ok(None);
        }
        ensure!(
            self.data.len() == first.rgba.len() / 4,
            "invalid ACI alpha length"
        );
        // Type 1's 435bf0/432ee0 interpolates two flat colours, not two
        // surfaces. The source of these colours has not been established.
        ensure!(self.kind == 2, "unsupported ACI type 1 two-colour blend");
        let mut params = crate::age::Display::default();
        params.clips = clips;
        destination.blit_with_mask(first, Some(second), b, &params, Some(&self.data));
        Ok(Some(crate::age::filter::Write {
            slot: b.destination,
            image: destination,
            release_scratch: false,
        }))
    }
}

#[cfg(test)]
pub(crate) fn masked_blend(
    bytes: &[u8],
    first: &Bitmap,
    second: &Bitmap,
    destination: Bitmap,
    b: Copy,
    clips: std::collections::BTreeMap<u32, [i32; 4]>,
) -> Result<Option<crate::age::filter::Write>> {
    Mask::decode(bytes)?.blend(first, second, destination, b, clips)
}

#[cfg(test)]
#[path = "age_agf_tests.rs"]
mod tests;
