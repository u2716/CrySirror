// SPDX-License-Identifier: MPL-2.0
//! Native a/d pictures (tyou.exe 44E9C0 and 44EF10; Tngg.exe 479E20, 47AA50
//! and 421970). The program fixes three delimiter bytes and the order of the
//! header fields. Both leave exact traces in every picture, so the layout is
//! recovered from the volume itself and no per-title table is needed.
use super::*;
use crysirror_image::{ImageSurface, png_uncompressed_len, rgba_len};

/// Decoded bytes kept for each member while the directory is read.
const HEAD: usize = 512;
const FIELDS: std::ops::RangeInclusive<usize> = 6..=32;

/// One member of the b, n and o banks.
struct Member {
    volume: Arc<dyn AssetReader>,
    at: u64,
    size: u64,
    stored: u64,
    /// Ordinal in the b bank. Difference pictures name their base with it.
    slot: Option<usize>,
    /// Members of the four-digit directories omit the leading type byte.
    untyped: bool,
    head: Vec<u8>,
}

impl Member {
    fn load(&self, limit: u64) -> Result<Vec<u8>> {
        ensure!(
            self.size <= limit && self.stored <= limit,
            "Cyberworks image byte limit"
        );
        let raw = bytes(self.volume.as_ref(), self.at, self.stored, limit)?;
        let mut data = if self.size == self.stored {
            raw
        } else {
            crysirror_resource::lzss::decompress_exact_12_4(&raw, usize::try_from(self.size)?)?
        };
        if self.untyped {
            data.insert(0, b'a');
        }
        Ok(data)
    }
    fn is_png(&self) -> bool {
        wrapped_png(&self.head, self.size).is_some()
    }
}

/// Offset of the PNG file in a b or c member. A big-endian length follows the
/// type byte. Zero is an unset length, and padding may precede the file.
pub(super) fn wrapped_png(head: &[u8], size: u64) -> Option<usize> {
    if !matches!(head.first(), Some(b'b' | b'c')) {
        return None;
    }
    let declared = u32::from_be_bytes(head.get(1..5)?.try_into().ok()?);
    let at = if declared == 0 {
        5
    } else {
        usize::try_from(size.checked_sub(u64::from(declared))?).ok()?
    };
    (at >= 5 && head.get(at..)?.starts_with(b"\x89PNG\r\n\x1a\n")).then_some(at)
}

/// Start of a 12/4 stream. The input may end within a token.
pub(super) fn unpack_head(input: &[u8], size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size);
    let mut at = 0;
    while let Some(&flags) = input.get(at) {
        at += 1;
        for bit in 0..8 {
            if out.len() >= size {
                return out;
            }
            if flags >> bit & 1 != 0 {
                let Some(&byte) = input.get(at) else {
                    return out;
                };
                at += 1;
                out.push(byte);
                continue;
            }
            let Some(&[low, high]) = input.get(at..at + 2) else {
                return out;
            };
            at += 2;
            let position = usize::from(low) | usize::from(high & 0xf0) << 4;
            // The ring starts at FEE, so this is the distance behind the cursor.
            let distance = (4096 + 0xfee + out.len() - position - 1) % 4096 + 1;
            for _ in 0..(high & 15) + 3 {
                let byte = out.len().checked_sub(distance).map_or(0, |n| out[n]);
                out.push(byte);
            }
        }
    }
    out.truncate(size);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Layout {
    /// Number base, end of a field, and the digit zero.
    delimiters: [u8; 3],
    fields: usize,
    width: usize,
    height: usize,
    pixels: usize,
    /// Absent when a volume contains complete opaque pictures only.
    masks: Option<Masks>,
    /// Header position of the b slot a difference is applied to.
    base: Option<usize>,
    /// Direct3D programs upload the rows as stored (4464D0). They are also the
    /// ones with c and d pictures. GDI programs keep bottom-up DIB rows.
    top_down: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct Masks {
    flags: usize,
    alpha: usize,
    map: usize,
}

/// Flag 2 adds a second map for blended pixels. d pictures have one only.
fn map_count(kind: u8, flags: u32) -> usize {
    if kind == b'd' || flags & 2 == 0 { 1 } else { 2 }
}

struct Header {
    values: Vec<u32>,
    /// Start of the pixel data.
    end: usize,
}

fn header(data: &[u8], [radix, end, zero]: [u8; 3], fields: usize) -> Option<Header> {
    let digit = |b: u8| if b == zero { 0 } else { u32::from(b) };
    let radix_value = u32::from(radix);
    let mut at = 2;
    let mut values = Vec::with_capacity(fields);
    for _ in 0..fields {
        let low = digit(*data.get(at)?);
        at += 1;
        let (mut middle, mut high) = (0, 0u32);
        loop {
            let byte = *data.get(at)?;
            at += 1;
            if byte == end {
                break;
            } else if byte == radix {
                high += 1;
            } else {
                middle = digit(byte);
            }
        }
        values.push(
            high.checked_mul(radix_value)?
                .checked_add(middle)?
                .checked_mul(radix_value)?
                .checked_add(low)?,
        );
    }
    Some(Header { values, end: at })
}

fn stride(width: u32) -> u64 {
    (u64::from(width) * 3).next_multiple_of(4)
}
fn pixel_bytes(width: u32, height: u32, size: u32) -> bool {
    let plane = u64::from(width) * u64::from(height);
    (1..0x8000).contains(&width)
        && (1..0x8000).contains(&height)
        && [plane, plane * 3, plane * 4, stride(width) * u64::from(height)]
            .contains(&u64::from(size))
}
fn map_bytes(pixels: u64, size: u32) -> bool {
    // The 2005 encoder always starts another byte.
    u64::from(size) == pixels.div_ceil(8) || u64::from(size) == pixels / 8 + 1
}

struct Sample<'a> {
    kind: u8,
    slot: Option<usize>,
    values: &'a [u32],
    /// Bytes after the header.
    rest: u64,
}

/// Recover the layout. Every parsed picture has to satisfy it, so a wrong
/// guess leaves the pictures unavailable instead of drawing noise.
fn infer(members: &[Member], direct3d: bool) -> Option<Layout> {
    let native: Vec<_> = members
        .iter()
        .filter(|m| matches!(m.head.first(), Some(b'a' | b'd')) && m.head.len() > 21)
        .collect();
    let mut ends = [0usize; 256];
    for m in &native {
        ends[usize::from(m.head[1])] += 1;
    }
    let end = (0..=255u8).max_by_key(|&b| ends[usize::from(b)])?;
    let native: Vec<_> = native.into_iter().filter(|m| m.head[1] == end).collect();
    if native.is_empty() {
        return None;
    }
    let top_down =
        direct3d || members.iter().any(Member::is_png) || native.iter().any(|m| m.head[0] == b'd');
    let layout = FIELDS.into_iter().find_map(|fields| {
        // The radix and the zero digit exceed every ordinary digit.
        let mut seen = [false; 256];
        for m in &native {
            let mut left = fields;
            for (i, &b) in m.head[2..].iter().enumerate() {
                if b != end {
                    seen[usize::from(b)] = true;
                } else if i != 0 {
                    left -= 1;
                    if left == 0 {
                        break;
                    }
                }
            }
        }
        let mut top = (0..=255u8).rev().filter(|&b| seen[usize::from(b)]);
        let (high, low) = (top.next()?, top.next()?);
        [[low, end, high], [high, end, low]]
            .into_iter()
            .find_map(|delimiters| fit(&native, delimiters, fields))
    });
    layout.map(|layout| Layout { top_down, ..layout })
}

fn fit(native: &[&Member], delimiters: [u8; 3], fields: usize) -> Option<Layout> {
    let parsed: Vec<_> = native
        .iter()
        .filter_map(|m| Some((*m, header(&m.head, delimiters, fields)?)))
        .collect();
    // Only a header longer than the retained head may be left out.
    if parsed.len() * 10 < native.len() * 9 {
        return None;
    }
    let samples: Vec<_> = parsed
        .iter()
        .map(|(m, h)| {
            Some(Sample {
                kind: m.head[0],
                slot: m.slot,
                values: &h.values,
                rest: (m.size + u64::from(m.untyped)).checked_sub(h.end as u64)?,
            })
        })
        .collect::<Option<_>>()?;
    let complete = |s: &Sample, i: usize| s.rest != 0 && u64::from(s.values[i]) == s.rest;
    let pixels = (0..fields).max_by_key(|&i| {
        // Prefer the first field on equal counts.
        let count = samples.iter().filter(|s| complete(s, i)).count();
        (count, std::cmp::Reverse(i))
    })?;
    let (whole, partial): (Vec<_>, Vec<_>) = samples.iter().partition(|s| complete(s, pixels));
    if whole.is_empty() {
        return None;
    }
    let pairs = (0..fields).flat_map(|w| (0..fields).map(move |h| (w, h)));
    // A padded row tells the two apart. Otherwise most pictures are landscape.
    let (width, height) = pairs
        .filter(|&(w, h)| {
            ![w, h].contains(&pixels)
                && w != h
                && whole
                    .iter()
                    .all(|s| pixel_bytes(s.values[w], s.values[h], s.values[pixels]))
        })
        .max_by_key(|&(w, h)| whole.iter().filter(|s| s.values[w] >= s.values[h]).count())?;
    let masks = if partial.is_empty() {
        None
    } else {
        Some(masks(&whole, &partial, [width, height, pixels], fields)?)
    };
    let mut base = None;
    if let Some(m) = &masks {
        let is_difference = |s: &Sample| {
            let flags = s.values[m.flags];
            flags & 1 != 0 && s.values[m.map] != 0 && map_count(s.kind, flags) == 1
        };
        let own: Vec<_> = samples
            .iter()
            .filter(|s| s.kind == b'a' && s.slot.is_some() && !is_difference(s))
            .collect();
        if samples.iter().any(is_difference) {
            // A single picture would match any field by chance.
            base = (0..fields).find(|&i| {
                own.len() > 1 && own.iter().all(|s| Some(s.values[i] as usize) == s.slot)
            });
        }
    }
    Some(Layout {
        delimiters,
        fields,
        width,
        height,
        pixels,
        masks,
        base,
        top_down: false,
    })
}

fn masks(
    whole: &[&Sample],
    partial: &[&Sample],
    [width, height, pixels]: [usize; 3],
    fields: usize,
) -> Option<Masks> {
    let free: Vec<_> = (0..fields)
        .filter(|i| ![width, height, pixels].contains(i))
        .collect();
    let flags = free.iter().copied().filter(|&i| {
        whole.iter().all(|s| s.values[i] == 0)
            && partial.iter().all(|s| matches!(s.values[i], 1..=7))
    });
    let maps = |i: usize| {
        whole.iter().all(|s| s.values[i] == 0)
            && partial.iter().all(|s| {
                let plane = u64::from(s.values[width]) * u64::from(s.values[height]);
                // The size fields of a d picture are unused.
                s.values[i] == 0 || s.kind == b'd' || map_bytes(plane, s.values[i])
            })
    };
    for flags in flags {
        for &map in free.iter().filter(|&&i| i != flags && maps(i)) {
            for &alpha in free.iter().filter(|&&i| i != flags && i != map) {
                if partial.iter().all(|s| {
                    let blended = if s.values[flags] & 4 != 0 {
                        u64::from(s.values[alpha])
                    } else {
                        0
                    };
                    map_count(s.kind, s.values[flags]) as u64 * u64::from(s.values[map])
                        + blended
                        + u64::from(s.values[pixels])
                        == s.rest
                }) {
                    return Some(Masks { flags, alpha, map });
                }
            }
        }
    }
    None
}

/// Sizes and offsets of one parsed native picture.
struct Parts {
    width: u32,
    height: u32,
    flags: u32,
    map: usize,
    maps: usize,
    alpha: usize,
    pixels: usize,
    difference: bool,
    /// Absent when the header does not name the base.
    base: Option<usize>,
    at: usize,
}

impl Layout {
    fn parts(&self, data: &[u8]) -> Result<Parts> {
        ensure!(
            data.get(1) == Some(&self.delimiters[1]),
            "unknown Cyberworks image header"
        );
        let h = header(data, self.delimiters, self.fields)
            .context("truncated Cyberworks image header")?;
        let v = |i: usize| h.values[i];
        let (flags, map, alpha, maps) = match &self.masks {
            Some(m) => {
                let flags = v(m.flags);
                let alpha = if flags & 4 != 0 { v(m.alpha) } else { 0 };
                let maps = map_count(data[0], flags);
                (flags, v(m.map) as usize, alpha as usize, maps)
            }
            None => (0, 0, 0, 1),
        };
        let difference = maps == 1 && flags & 1 != 0 && map != 0;
        let base = self.base.filter(|_| difference).map(|i| v(i) as usize);
        Ok(Parts {
            width: v(self.width),
            height: v(self.height),
            flags,
            map,
            maps,
            alpha,
            pixels: v(self.pixels) as usize,
            difference,
            base,
            at: h.end,
        })
    }

    /// Decode a picture. `base` supplies the complete member of a difference.
    fn decode(&self, data: &[u8], base: Option<Vec<u8>>) -> Result<ImageSurface> {
        let p = self.parts(data)?;
        let mut c = Cursor::new(&data[p.at..]);
        let Some(mut base) = base.filter(|_| p.difference) else {
            ensure!(data[0] == b'a', "Cyberworks d picture requires a base");
            return complete(&p, &mut c, self.top_down);
        };
        let map = c.take(p.map)?;
        let changed = |n: usize| {
            (0..n).filter(move |i| map.get(i / 8).is_some_and(|byte| byte >> (i % 8) & 1 != 0))
        };
        if data[0] == b'd' {
            // 445500: the base is an ordinary PNG, stored from the top row.
            let mut image = crysirror_image::decode_standard(
                wrapped_png(&base, base.len() as u64)
                    .map(|at| &base[at..])
                    .context("Cyberworks d picture requires a PNG base")?,
            )?;
            let n = image.rgba.len() / 4;
            ensure!(map_bytes(n as u64, p.map as u32), "Cyberworks d picture map");
            let alpha = c.take(p.alpha)?;
            let color = c.take(p.pixels)?;
            for (i, (bgr, &a)) in changed(n).zip(color.chunks_exact(3).zip(alpha)) {
                image.rgba[i * 4..i * 4 + 4].copy_from_slice(&[bgr[2], bgr[1], bgr[0], a]);
            }
            return Ok(image);
        }
        // 47AA50 replaces pixels of the base buffer before it is drawn.
        ensure!(
            base.first() == Some(&b'a'),
            "Cyberworks difference base type"
        );
        let b = self.parts(&base)?;
        ensure!(
            !b.difference && b.map == 0 && [b.width, b.height] == [p.width, p.height],
            "Cyberworks difference base size"
        );
        let start = b.at;
        let target = start.checked_add(b.alpha).context("Cyberworks base size")?;
        let target = base
            .get_mut(target..)
            .and_then(|t| t.get_mut(..b.pixels))
            .context("truncated Cyberworks base")?;
        let color = c.take(p.pixels)?;
        for (i, bgr) in changed(target.len() / 3).zip(color.chunks_exact(3)) {
            target[i * 3..i * 3 + 3].copy_from_slice(bgr);
        }
        complete(&b, &mut Cursor::new(&base[start..]), self.top_down)
    }
}

fn complete(p: &Parts, c: &mut Cursor<'_>, top_down: bool) -> Result<ImageSurface> {
    let (width, height) = (p.width as usize, p.height as usize);
    ensure!(
        (1..0x8000).contains(&width) && (1..0x8000).contains(&height),
        "Cyberworks image dimensions"
    );
    let mut rgba = vec![0; rgba_len(p.width, p.height)?];
    let plane = width * height;
    let row = stride(p.width) as usize;
    let opaque = |rgba: &mut [u8], data: &[u8], row: usize, step: usize| {
        for (out, line) in rgba.chunks_exact_mut(width * 4).zip(data.chunks_exact(row)) {
            for (q, s) in out.chunks_exact_mut(4).zip(line.chunks_exact(step)) {
                let [b, g, r] = if step == 1 {
                    [s[0]; 3]
                } else {
                    [s[0], s[1], s[2]]
                };
                q.copy_from_slice(&[r, g, b, if step == 4 { s[3] } else { 255 }]);
            }
        }
    };
    if p.map == 0 {
        let alpha = c.take(p.alpha)?;
        let data = c.take(p.pixels)?;
        match p.pixels {
            n if n == row * height => opaque(&mut rgba, data, row, 3),
            n if n == plane * 3 => opaque(&mut rgba, data, width * 3, 3),
            n if n == plane => opaque(&mut rgba, data, width, 1),
            n if n == plane * 4 => opaque(&mut rgba, data, width * 4, 4),
            _ => bail!("Cyberworks raw image size mismatch"),
        }
        if p.flags & 4 != 0 {
            ensure!(
                alpha.len() == row * height,
                "Cyberworks alpha plane size mismatch"
            );
            for (out, line) in rgba.chunks_exact_mut(width * 4).zip(alpha.chunks_exact(row)) {
                for (q, a) in out.chunks_exact_mut(4).zip(line.chunks_exact(3)) {
                    q[3] = a[0];
                }
            }
        }
    } else {
        ensure!(
            map_bytes(plane as u64, p.map as u32),
            "unknown Cyberworks image flags {}",
            p.flags
        );
        let solid = c.take(p.map)?;
        // A single map has no blended pixels.
        let blended = c.take(p.map * (p.maps - 1))?;
        // Some planes omit the last bytes. The program reads on into the colors.
        let mut alpha = c.data[c.at..].iter().step_by(3);
        c.take(p.alpha)?;
        for (i, q) in rgba.chunks_exact_mut(4).enumerate() {
            let set = |map: &[u8]| map.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 != 0);
            let a = if set(blended) {
                // Without an alpha plane these pixels stay clear.
                if p.flags & 4 == 0 {
                    continue;
                }
                *alpha.next().context("Cyberworks alpha plane short")?
            } else if set(solid) {
                255
            } else {
                continue;
            };
            let bgr = c.take(3)?;
            q.copy_from_slice(&[bgr[2], bgr[1], bgr[0], a]);
        }
    }
    if !top_down {
        let rows = rgba.chunks_exact(width * 4).rev();
        rgba = rows.flatten().copied().collect();
    }
    Ok(ImageSurface {
        width: p.width,
        height: p.height,
        rgba,
    })
}

/// Pictures of one directory, resolved together after its rows are known.
#[derive(Default)]
pub(super) struct Bank {
    members: Vec<Member>,
    slots: Vec<usize>,
}

pub(super) struct Pictures {
    members: Vec<Member>,
    slots: Vec<usize>,
    layout: Option<Layout>,
}

impl Bank {
    /// Returns the index for [`Pictures::plan`].
    pub fn add(
        &mut self,
        cx: &DecodeContext,
        volume: Arc<dyn AssetReader>,
        entry: &crate::CyberworksPathEntry,
        old: bool,
    ) -> Result<usize> {
        cx.check_cancelled()?;
        let (size, stored) = (entry.size, entry.stored_size);
        let read = stored.min(HEAD as u64);
        let raw = bytes(volume.as_ref(), entry.offset, read, cx.limits.max_probe_bytes)?;
        let mut head = if size == stored {
            raw
        } else {
            unpack_head(&raw, HEAD.min(usize::try_from(size)?))
        };
        let ordinary = head.starts_with(b"\x89PNG") || head.starts_with(b"BM");
        let untyped = old && !ordinary && wrapped_png(&head, size).is_none();
        if untyped {
            head.insert(0, b'a');
        }
        let index = self.members.len();
        let slot = (entry.kind[0] == b'b').then_some(self.slots.len());
        if slot.is_some() {
            self.slots.push(index);
        }
        self.members.push(Member {
            volume,
            at: entry.offset,
            size,
            stored,
            slot,
            untyped,
            head,
        });
        Ok(index)
    }

    pub fn finish(self, direct3d: bool) -> Arc<Pictures> {
        let layout = infer(&self.members, direct3d);
        Arc::new(Pictures {
            layout,
            members: self.members,
            slots: self.slots,
        })
    }
}

impl Pictures {
    fn parts(&self, member: &Member, limit: u64) -> Result<Option<Parts>> {
        let (Some(layout), Some(b'a' | b'd')) = (&self.layout, member.head.first()) else {
            return Ok(None);
        };
        // A picture of several megapixels has a header longer than the head.
        match layout.parts(&member.head) {
            Ok(parts) => Ok(Some(parts)),
            Err(_) if member.head.get(1) == Some(&layout.delimiters[1]) => {
                layout.parts(&member.load(limit)?).map(Some)
            }
            Err(_) => Ok(None),
        }
    }

    /// Complete member a difference is applied to. Titles without a base
    /// number in the header store the differences after their base.
    fn base(&self, index: usize, parts: &Parts, limit: u64) -> Result<Option<&Member>> {
        if !parts.difference {
            return Ok(None);
        }
        if let Some(slot) = parts.base {
            let member = self.slots.get(slot).map(|&i| &self.members[i]);
            return member
                .with_context(|| format!("missing Cyberworks base picture {slot}"))
                .map(Some);
        }
        let on_png = self.members[index].head[0] == b'd';
        for member in self.members[..index].iter().rev() {
            if member.is_png() {
                return Ok(on_png.then_some(member));
            }
            let Some(other) = self.parts(member, limit)? else {
                break;
            };
            if other.difference {
                continue;
            }
            let same = [other.width, other.height] == [parts.width, parts.height];
            return Ok((!on_png && same).then_some(member));
        }
        Ok(None)
    }

    fn size(&self, index: usize, limit: u64) -> Result<Option<[u32; 2]>> {
        let member = &self.members[index];
        let Some(parts) = self.parts(member, limit)? else {
            return Ok(None);
        };
        if member.head[0] == b'a' {
            return Ok(Some([parts.width, parts.height]));
        }
        let base = self
            .base(index, &parts, limit)?
            .context("Cyberworks d picture has no base")?;
        let png = wrapped_png(&base.head, base.size)
            .context("Cyberworks d picture requires a PNG base")?;
        let mut size = Cursor::new(
            base.head
                .get(png + 16..)
                .context("short Cyberworks base picture")?,
        );
        Ok(Some([size.be32()?, size.be32()?]))
    }

    /// Output size and decoder of a native picture. `None` leaves the member
    /// to the ordinary PNG and BMP reader, or unavailable. One damaged or
    /// deleted member does not affect its neighbours.
    pub fn plan(self: &Arc<Self>, index: usize, cx: &DecodeContext) -> Option<(u64, Plan)> {
        let limit = cx.limits.max_entry_size;
        let [width, height] = self.size(index, limit).ok()??;
        rgba_len(width, height).ok()?;
        let size = png_uncompressed_len(width, height).ok()? as u64;
        if size > limit {
            return None;
        }
        let bank = self.clone();
        Some((
            size,
            decode_context(move |_, _, active| {
                active.check_cancelled()?;
                let layout = bank.layout.as_ref().context("Cyberworks image layout")?;
                let limit = active.limits.max_entry_size;
                let data = bank.members[index].load(limit)?;
                let base = bank
                    .base(index, &layout.parts(&data)?, limit)?
                    .map(|member| member.load(limit))
                    .transpose()?;
                let image = layout.decode(&data, base)?;
                crysirror_image::encode_png_uncompressed(&image)
            }),
        ))
    }
}

#[cfg(test)]
mod tests;
