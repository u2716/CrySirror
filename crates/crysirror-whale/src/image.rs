// SPDX-License-Identifier: MPL-2.0
//! Pictures of sprites. A picture can name another one it is laid over, as
//! faces do, and scripts can have it cut, turned and coloured as it is read.
use crate::{
    files::Names,
    value::decode,
};
use anyhow::{Context, Result};
use crysirror_image::{ImageSurface};
use std::sync::{Arc, Mutex};

/// What is done to a picture as it is read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Filter {
    pub negative: bool,
    pub gray: bool,
    /// 1 across, 2 down, 3 both.
    pub turn: i32,
    pub contrast: [i32; 2],
    pub color: [i32; 3],
    pub hsl: [i32; 3],
    pub blur: [i32; 2],
    pub mosaic: [i32; 2],
}

/// A picture as a script asks for it.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Want {
    /// A path in CP932, with the picture beneath after a question mark.
    pub name: Vec<u8>,
    /// Stand on the middle of the bottom of a canvas of this size.
    pub stand: Option<[i32; 2]>,
    /// `x`, `y`, width and height of a part; in the middle for an `x` of -1.
    pub cut: Option<[i32; 4]>,
    pub filter: Filter,
}

/// A picture with its pixels until they are uploaded.
#[derive(Debug)]
pub(crate) struct Sheet {
    /// In pixels of the picture.
    pub pixels: [i32; 2],
    /// Where it lies on the one beneath.
    pub offset: [i32; 2],
    /// Has a pixel for each of the large screen.
    pub high: bool,
    pub opaque: bool,
    rgba: Mutex<Arc<[u8]>>,
    asset: Mutex<Option<String>>,
}

/// What the file of a picture says besides pixels.
#[derive(Debug, Default, PartialEq)]
struct Tags {
    base: Vec<u8>,
    at: [i32; 2],
    how: i32,
}

fn tlg_tags(bytes: &[u8]) -> Option<Tags> {
    let rest = bytes.strip_prefix(b"TLG0.0\0sds\x1a")?;
    let word = |bytes: &[u8]| Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize);
    let mut rest = rest.get(4 + word(rest)?..)?;
    let mut tags = Tags::default();
    while let Some(chunk) = rest.strip_prefix(b"tags") {
        let size = word(chunk)?;
        let mut list = chunk.get(4..4 + size)?;
        rest = &chunk[4 + size..];
        // `length:name=length:value,` again and again.
        let mut part = |end: u8| {
            let colon = list.iter().position(|b| *b == b':')?;
            let size: usize = std::str::from_utf8(&list[..colon]).ok()?.parse().ok()?;
            let own = list.get(colon + 1..colon + 1 + size)?;
            list = &list[colon + 1 + size..];
            list = list.strip_prefix(&[end]).unwrap_or(list);
            Some(own)
        };
        while let Some(name) = part(b'=') {
            let value = part(b',')?;
            let half = || word(value).map(|n| n as u16 as i16 as i32);
            match name {
                [1] => tags.base = value.iter().copied().take_while(|b| *b != 0).collect(),
                [2] => tags.at[0] = half()?,
                [3] => tags.at[1] = half()?,
                [4] => tags.how = word(value)? as i32,
                _ => {}
            }
        }
    }
    Some(tags)
}

fn png_tags(bytes: &[u8]) -> Option<Tags> {
    let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut tags = Tags::default();
    while rest.len() >= 12 {
        let size = u32::from_be_bytes(rest[..4].try_into().ok()?) as usize;
        let own = rest.get(8..8 + size)?;
        if &rest[4..8] == b"tEXt"
            && let Some(end) = own.iter().position(|b| *b == 0)
        {
            let value = &own[end + 1..];
            let text = std::str::from_utf8(value).unwrap_or("").trim();
            match &own[..end] {
                b"Name" => tags.base = value.to_vec(),
                b"Left" => tags.at[0] = i64::from_str_radix(text, 16).unwrap_or(0) as u16 as i16 as i32,
                b"Top" => tags.at[1] = i64::from_str_radix(text, 16).unwrap_or(0) as u16 as i16 as i32,
                b"Mode" => tags.how = text.parse().unwrap_or(0),
                _ => {}
            }
        }
        rest = rest.get(12 + size..)?;
    }
    Some(tags)
}

/// Lays `over` on `base` in one of the ways a tag can ask for.
fn lay(base: &mut ImageSurface, over: &ImageSurface, at: [i32; 2], how: i32) {
    let (w, h) = (base.width as i32, base.height as i32);
    for y in at[1].max(0)..h.min(at[1] + over.height as i32) {
        for x in at[0].max(0)..w.min(at[0] + over.width as i32) {
            let from = ((y - at[1]) as usize * over.width as usize + (x - at[0]) as usize) * 4;
            let to = (y as usize * w as usize + x as usize) * 4;
            let (s, d) = (&over.rgba[from..from + 4], &mut base.rgba[to..to + 4]);
            match how {
                0 => d.copy_from_slice(s),
                1 => {
                    if s[3] != 0 {
                        d.copy_from_slice(s);
                    }
                }
                2 => d.iter_mut().zip(s).for_each(|(d, s)| *d ^= s),
                _ => {
                    let (a, under) = (u32::from(s[3]), u32::from(d[3]));
                    let all = a * 255 + under * (255 - a);
                    if all > 0 {
                        for i in 0..3 {
                            let sum = u32::from(s[i]) * a * 255 + u32::from(d[i]) * under * (255 - a);
                            d[i] = ((sum + all / 2) / all) as u8;
                        }
                        d[3] = ((all + 127) / 255) as u8;
                    }
                }
            }
        }
    }
}

fn cut(image: &ImageSurface, [x, y, w, h]: [i32; 4]) -> ImageSurface {
    let mut out = ImageSurface { width: w.max(1) as u32, height: h.max(1) as u32, rgba: vec![] };
    out.rgba = vec![0; out.width as usize * out.height as usize * 4];
    lay(&mut out, image, [-x, -y], 0);
    out
}

impl Filter {
    fn apply(&self, mut image: ImageSurface, check: &dyn Fn() -> Result<()>) -> Result<ImageSurface> {
        if self.negative {
            image.rgba.chunks_exact_mut(4).for_each(|t| t[..3].iter_mut().for_each(|c| *c = !*c));
        }
        if self.gray {
            for t in image.rgba.chunks_exact_mut(4) {
                let sum = f64::from(t[0]) * 0.299 + f64::from(t[1]) * 0.587 + f64::from(t[2]) * 0.114;
                t[..3].fill((sum + 0.5) as u8);
            }
        }
        let line = image.width as usize * 4;
        if self.turn & 1 != 0 && line > 0 {
            for row in image.rgba.chunks_exact_mut(line) {
                let (texels, _) = row.as_chunks_mut::<4>();
                texels.reverse();
            }
        }
        if self.turn & 2 != 0 && line > 0 {
            image.rgba = image.rgba.chunks_exact(line).rev().flatten().copied().collect();
        }
        if self.contrast != [0; 2] {
            image.adjust_contrast(self.contrast[0], self.contrast[1]);
        }
        if self.color != [0; 3] {
            image.adjust_levels(self.color);
        }
        if self.hsl != [0; 3] {
            image.adjust_hsl(self.hsl[0], self.hsl[1], self.hsl[2]);
        }
        if self.blur != [0; 2] {
            image = image.blur_by_alpha(self.blur.map(|n| n.clamp(0, 8192) as u16), check)?;
        }
        if self.mosaic.iter().all(|n| *n > 0) {
            image.mosaic_by_alpha(self.mosaic.map(|n| n as u32));
        }
        Ok(image)
    }
}

fn tlg_channels(bytes: &[u8]) -> Option<u8> {
    let raw = if bytes.starts_with(b"TLG0.0\0sds\x1a") { bytes.get(15..)? } else { bytes };
    raw.starts_with(b"TLG").then(|| raw.get(11).copied()).flatten()
}
/// The folder a path is in, with its slash.
fn folder(name: &str) -> &str {
    name.rfind(['/', '\\']).map_or("", |at| &name[..=at])
}

impl Want {
    pub fn plain(name: &[u8]) -> Self {
        Self { name: name.to_vec(), ..Self::default() }
    }
    /// The large picture of a name when there is one, and its tags.
    fn read(names: &Names, name: &str, scale: f64) -> Result<Option<(ImageSurface, Tags, bool)>> {
        let mut found = None;
        if scale > 1.0 {
            found = names.read(&format!("z/{name}"))?.map(|bytes| (bytes, true));
        }
        if found.is_none() {
            found = names.read(name)?.map(|bytes| (bytes, false));
        }
        let Some((bytes, high)) = found else { return Ok(None) };
        let tags = tlg_tags(&bytes).or_else(|| png_tags(&bytes)).unwrap_or_default();
        let image = if bytes.starts_with(b"TLG") {
            crysirror_formats_arc::images_a::tlg_sheet(&bytes)
        } else {
            names.images.decode(name, &bytes)
        };
        let mut image = image.with_context(|| name.to_owned())?;
        if let Some(opacity) = crysirror_image::jpeg_alpha::opacity(&bytes, [image.width, image.height])? {
            image.rgba.chunks_exact_mut(4).zip(opacity).for_each(|(t, a)| t[3] = a);
        }
        // Without a plane of its own a picture covers everything.
        let plane = tlg_channels(&bytes) == Some(4);
        if !plane && image.rgba.chunks_exact(4).all(|t| t[3] == 0) {
            image.rgba.chunks_exact_mut(4).for_each(|t| t[3] = 255);
        }
        Ok(Some((image, tags, high)))
    }
    pub fn load(&self, names: &Names, scale: f64, check: &dyn Fn() -> Result<()>) -> Result<Option<Sheet>> {
        let name = decode(&self.name);
        let (first, under) = name.split_once('?').map_or((&name[..], None), |(a, b)| (a, Some(b)));
        let Some((mut image, tags, high)) = Self::read(names, first, scale)? else { return Ok(None) };
        let mut offset = tags.at;
        let under = under.map(str::to_owned).unwrap_or_else(|| decode(&tags.base));
        if !under.is_empty() {
            let under = format!("{}{under}", folder(first));
            match Self::read(names, &under, scale)? {
                Some((mut base, own, _)) => {
                    lay(&mut base, &image, tags.at, if tags.how < 0 { 4 } else { tags.how });
                    (image, offset) = (base, own.at);
                }
                None => log::warn!("Whale: no {under} beneath {first}"),
            }
        }
        check()?;
        let large = |n: i32| if high { (f64::from(n) * scale + 0.5) as i32 } else { n };
        if let Some([x, y, w, h]) = self.cut.filter(|[_, _, w, h]| *w > 0 && *h > 0) {
            let (w, h) = (large(w), large(h));
            let x = if x == -1 { (image.width as i32 - w) >> 1 } else { large(x) };
            image = cut(&image, [x, large(y), w, h]);
        }
        image = self.filter.apply(image, check)?;
        if let Some(size) = self.stand {
            let [w, h] = size.map(large);
            offset = [(w - image.width as i32) >> 1, h - image.height as i32];
            image = cut(&image, [-offset[0], -offset[1], w, h]);
        }
        Ok(Some(Sheet { offset, ..Sheet::new(image, high) }))
    }
}

impl Sheet {
    pub fn new(image: ImageSurface, high: bool) -> Self {
        Self {
            pixels: [image.width as i32, image.height as i32],
            offset: [0; 2],
            high,
            opaque: image.rgba.chunks_exact(4).all(|t| t[3] == 255),
            rgba: Mutex::new(image.rgba.into()),
            asset: Mutex::new(None),
        }
    }
    pub fn alpha(&self, x: i32, y: i32) -> u8 {
        let at = (y as usize * self.pixels[0] as usize + x as usize) * 4 + 3;
        self.rgba.lock().ok().and_then(|rgba| rgba.get(at).copied()).unwrap_or(0)
    }
    pub fn bytes(&self) -> usize {
        self.pixels.iter().map(|n| *n as usize).product::<usize>() * 4
    }
    /// The size in the units of scripts.
    pub fn size(&self, scale: f64) -> [i32; 2] {
        self.pixels.map(|n| if self.high { (f64::from(n) / scale + 0.5) as i32 } else { n })
    }
    pub fn asset(&self) -> Option<String> {
        self.asset.lock().ok()?.clone()
    }
    /// The pixels for an upload. Those of masks are needed again.
    pub fn take(&self) -> Arc<[u8]> {
        self.rgba.lock().map(|rgba| rgba.clone()).unwrap_or_else(|_| Arc::from([]))
    }
    /// Its pixels on a canvas, stretched by the nearest.
    pub fn copy(&self, [w, h]: [i32; 2], [(x0, own_w), (y0, own_h)]: [(i32, i32); 2]) -> ImageSurface {
        let rgba = self.take();
        let mut out = ImageSurface { width: w.max(1) as u32, height: h.max(1) as u32, rgba: vec![] };
        out.rgba = [0, 0, 0, 255].repeat(out.width as usize * out.height as usize);
        for y in y0.max(0)..h.min(y0 + own_h) {
            let from_y = i64::from(y - y0) * i64::from(self.pixels[1]) / i64::from(own_h.max(1));
            for x in x0.max(0)..w.min(x0 + own_w) {
                let from_x = i64::from(x - x0) * i64::from(self.pixels[0]) / i64::from(own_w.max(1));
                let from = (from_y * i64::from(self.pixels[0]) + from_x) as usize * 4;
                let to = (y as usize * w as usize + x as usize) * 4;
                if let Some(texel) = rgba.get(from..from + 4) {
                    out.rgba[to..to + 4].copy_from_slice(texel);
                }
            }
        }
        out
    }
    pub fn uploaded(&self, asset: String) {
        if let Ok(mut own) = self.asset.lock() {
            *own = Some(asset);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_name_the_picture_beneath() {
        let mut bytes = b"TLG0.0\0sds\x1a\x02\0\0\0xx".to_vec();
        let tags = b"1:\x02=4:\xce\0E\0,1:\x03=4:\xff\xff\0\0,1:\x04=4:\x01\0\0\0,1:\x01=5:a.tlg";
        bytes.extend(b"tags");
        bytes.extend((tags.len() as u32).to_le_bytes());
        bytes.extend(tags);
        assert_eq!(tlg_tags(&bytes), Some(Tags { base: b"a.tlg".to_vec(), at: [206, -1], how: 1 }));
        assert_eq!(tlg_tags(b"TLG5.0\0raw\x1a"), None);
    }

    #[test]
    fn laying_and_cutting_stay_inside() {
        let one = |c: u8, w: u32, h: u32| ImageSurface { width: w, height: h, rgba: [c, c, c, 255].repeat((w * h) as usize) };
        let mut base = one(1, 3, 2);
        lay(&mut base, &one(9, 2, 2), [2, 1], 4);
        lay(&mut base, &one(7, 2, 2), [-1, -1], 1);
        let red: Vec<u8> = base.rgba.chunks(4).map(|t| t[0]).collect();
        assert_eq!(red, [7, 1, 1, 1, 1, 9]);
        let part = cut(&base, [2, 1, 2, 1]);
        assert_eq!(part.rgba, [9, 9, 9, 255, 0, 0, 0, 0]);
    }
}
