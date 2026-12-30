// SPDX-License-Identifier: MPL-2.0
//! Translate individual Score channels to retained engine layers. Raster
//! geometry belongs to the shared canvas service, never a movie framebuffer.
use super::*;
use crysirror_image::canvas2d::{Canvas2d, PatternSource, Source, Style};
use crysirror_image::surface::{Surface, raster_op::Op};
use movie::{Sprite, word};
#[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
struct Shape {
    kind: u8,
    width: u32,
    height: u32,
    pen: u8,
    fore: u8,
    back: u8,
    pattern: u16,
    origin: [i32; 2],
    ink: u8,
    windows: bool,
}
// D4 encodes the System Windows palette as -100. Its reserved slots
// displace entries in the RGB cube and the single-channel ramps.
pub(super) fn windows_color(i: u8) -> [u8; 4] {
    let primaries = |v: u8, level: u8| {
        [
            if v & 1 == 0 { level } else { 0 },
            if v & 2 == 0 { level } else { 0 },
            if v & 4 == 0 { level } else { 0 },
        ]
    };
    let [r, g, b] = match i {
        0..=6 => primaries(i, 255),
        249..=254 => primaries(i - 248, 191),
        255 => [0; 3],
        20..=211 => {
            let n = match i {
                20..=31 => i - 2,
                32..=35 => i - 1,
                180..=183 => i + 1,
                184..=207 => i + 2,
                208..=211 => i + 3,
                _ => i,
            };
            match i {
                66 => [212, 8, 255],
                95 => [161, 102, 0],
                166 => [51, 110, 51],
                172 => [51, 51, 59],
                204 => [0, 51, 161],
                _ => [255 - n / 36 * 51, 255 - n / 6 % 6 * 51, 255 - n % 6 * 51],
            }
        }
        212..=238 => {
            let mut c = [0; 3];
            c[usize::from((i - 212) / 9)] = if i == 215 {
                144
            } else {
                [238, 221, 170, 136, 119, 85, 68, 34, 17][usize::from((i - 212) % 9)]
            };
            c
        }
        _ => {
            let rgb = if i < 20 {
                [
                    0x808080u32,
                    0xa0a0a4,
                    0xfffbf0,
                    0x333333,
                    0x996600,
                    0x336633,
                    0x003399,
                    0xcc00ff,
                    0x880000,
                    0xffcc66,
                    0xff99cc,
                    0xdddddd,
                    0xff9900,
                ][usize::from(i - 7)]
            } else {
                [
                    0x222230, 0xff9999, 0xffccff, 0x99d4ff, 0x99d499, 0xffff99, 0xf0f0f0, 0xa4c8f0,
                    0xc0dcc0, 0xc0c0c0,
                ][usize::from(i - 239)]
            };
            let [_, r, g, b] = rgb.to_be_bytes();
            [r, g, b]
        }
    };
    [r, g, b, 255]
}
fn color(index: u8, windows: bool) -> Result<[u8; 4]> {
    if windows {
        return Ok(windows_color(index));
    }
    let cube = |v: u8| 255 - 51 * v;
    let [r, g, b] = match index {
        0..=214 => [cube(index / 36), cube(index / 6 % 6), cube(index % 6)],
        255 => [0; 3],
        i => {
            let slot = i - 215;
            let v = (14 - slot % 10 - (slot % 10) / 2) * 17;
            match slot / 10 {
                0 => [v, 0, 0],
                1 => [0, v, 0],
                2 => [0, 0, v],
                _ => [v; 3],
            }
        }
    };
    Ok([r, g, b, 255])
}
/// BITD stores channel planes within each compressed row, but interleaves
/// uncompressed direct-color pixels. Row padding is never a visible pixel.
fn bitmap(
    member: &[u8],
    bytes: &[u8],
    fore: u8,
    back: u8,
    ink: u8,
    windows: bool,
) -> Result<Vec<u8>> {
    let (w, h, stride, _) = movie::bitmap_size(member)?;
    let depth = if word(member, 0)? >= 26 {
        member[31].max(1)
    } else {
        1
    };
    let size = stride * h as usize;
    let planar = bytes.len() != size;
    let raw = movie::unpack_bits(bytes, size)?;
    let mut rgba = if depth == 1 {
        crysirror_image::packed_pixels::mono_msb([w, h], stride, &raw, [[255; 4], [0, 0, 0, 255]])?
            .rgba
    } else {
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        let palette = if depth == 8 {
            word(member, if word(member, 0)? >= 30 { 34 } else { 32 })? as i16
        } else {
            0
        };
        for row in raw.chunks_exact(stride) {
            for x in 0..w as usize {
                let component = |k: usize| {
                    row[if planar {
                        k * w as usize + x
                    } else {
                        x * depth as usize / 8 + k
                    }]
                };
                let gray = |v| [v, v, v, 255];
                let pixel = match depth {
                    2 => gray([255, 163, 101, 0][((row[x / 4] >> (6 - x % 4 * 2)) & 3) as usize]),
                    4 => {
                        let slot = (row[x / 2] >> (4 - x % 2 * 4)) & 15;
                        let [_, r, g, b] = [
                            0xffffffu32,
                            0xbebebe,
                            0xffe600,
                            0x808080,
                            0x9fd8ff,
                            0x7c601b,
                            0x009e00,
                            0x8ed200,
                            0xde00bf,
                            0x8d00a3,
                            0xfa0039,
                            0xff8c32,
                            0x0000ea,
                            0x00f0db,
                            0x646464,
                            0,
                        ][slot as usize]
                            .to_be_bytes();
                        [r, g, b, 255]
                    }
                    8 => match palette {
                        0 => color(row[x], false)?,
                        -100 => windows_color(row[x]),
                        -2 => gray(255 - row[x]),
                        _ => bail!("unsupported BITD palette {palette}"),
                    },
                    16 => {
                        let v = u16::from_be_bytes([component(0), component(1)]);
                        let expand = |shift: u32| {
                            let c = ((v >> shift) & 31) as u8;
                            (c << 3) | (c >> 2)
                        };
                        [expand(10), expand(5), expand(0), 255]
                    }
                    32 => [component(1), component(2), component(3), 255],
                    _ => unreachable!(),
                };
                out.extend(pixel);
            }
        }
        out
    };
    let indexed = windows && depth == 8;
    let tint = fore != 255 || back != 0;
    // Multi-bit Windows cast images have an edge matte for inverse
    // and arithmetic transfers. Ink 32 keeps the full mono rectangle.
    let matte = ink == 8
        || (ink == 32 && (!windows || depth != 1))
        || (indexed && matches!(ink,4..=7|33..=35|37..=39));
    if matte {
        // Matte removes only edge-connected white. Enclosed white
        // islands remain opaque (unlike background-transparent ink).
        let w = w as usize;
        let n = rgba.len() / 4;
        let mut todo = Vec::new();
        let mark = |i: usize, rgba: &mut [u8], todo: &mut Vec<u32>| {
            if rgba[i * 4..i * 4 + 4] == [255; 4] {
                rgba[i * 4 + 3] = 0;
                todo.push(i as u32)
            }
        };
        for i in 0..n {
            if i < w || i >= n - w || i % w == 0 || i % w == w - 1 {
                mark(i, &mut rgba, &mut todo)
            }
        }
        while let Some(i) = todo.pop() {
            let i = i as usize;
            if i >= w {
                mark(i - w, &mut rgba, &mut todo)
            }
            if i + w < n {
                mark(i + w, &mut rgba, &mut todo)
            }
            if i % w > 0 {
                mark(i - 1, &mut rgba, &mut todo)
            }
            if i % w < w - 1 {
                mark(i + 1, &mut rgba, &mut todo)
            }
        }
    }
    let mut palette = win_ink::Palette::default();
    if ink == 4 || (ink == 9 && windows && back == 255) {
        for px in rgba.chunks_exact_mut(4) {
            if indexed {
                if ink == 9 {
                    palette.invert(px)
                } else if !tint {
                    for c in &mut px[..3] {
                        *c = !*c;
                    }
                }
            } else {
                for c in &mut px[..3] {
                    *c = !*c;
                }
            }
        }
    }
    if ink == 36 && depth != 1 {
        let key = color(back, windows)?;
        for px in rgba.chunks_exact_mut(4) {
            if px == key {
                px[3] = 0;
            }
        }
    }
    let fg = color(fore, windows)?;
    let bg = color(back, windows)?;
    if depth == 1 || fore != 255 || back != 0 {
        for px in rgba.chunks_exact_mut(4) {
            if px[3] == 0 {
                continue;
            }
            let black = px[..3] == [0; 3];
            let white = px[..3] == [255; 3];
            let value = match ink {
                1 | 3 | 5 | 7
                    if (matches!(ink, 1 | 3) && black) || (matches!(ink, 5 | 7) && white) =>
                {
                    if matches!(ink, 1 | 5) { fg } else { bg }
                }
                1 | 3 | 5 | 7 => [0; 4],
                36 if depth == 1 => {
                    if black {
                        fg
                    } else {
                        [0; 4]
                    }
                }
                0 | 4 | 8 if black => fg,
                0 | 4 | 8 if white => bg,
                0 | 8 if indexed && tint => [0; 4],
                _ => continue,
            };
            px.copy_from_slice(&value);
        }
    }
    Ok(rgba)
}
impl Shape {
    fn operation(self, m: &Movie) -> Result<Op> {
        let colorized = if self.kind == 1 && matches!(self.ink, 1 | 3 | 5 | 7) {
            let c = &m.cast[&self.pattern];
            self.fore != 255 || self.back != 0 || word(c, 0)? < 26 || c[31] <= 1
        } else {
            false
        };
        Ok(match self.ink {
            1 | 3 | 5 | 7 if colorized => Op::Copy,
            1 => Op::And,
            2 => Op::Xnor,
            3 => Op::OrNot,
            5 => Op::AndNot,
            6 => Op::Xor,
            7 => Op::Or,
            33 => Op::AddSat,
            34 => Op::AddWrap,
            35 if self.windows => Op::SubSat,
            35 => Op::SubSatBorrow,
            37 => Op::Max,
            38 => Op::SubWrap,
            39 => Op::Min,
            _ => Op::Copy,
        })
    }

    fn read(m: &Movie, s: &Sprite) -> Result<Self> {
        let [_, _, w, h] = s.rect;
        let mut v = Self {
            kind: s.kind,
            width: w as u32,
            height: h as u32,
            pen: s.pen,
            fore: s.fore,
            back: s.back,
            pattern: s.member,
            origin: [0; 2],
            ink: s.ink,
            windows: m.config.windows_palette,
        };
        ensure!(
            s.ink == 0 || (s.kind == 1 && matches!(s.ink, 1..=9 | 32..=39)),
            "unsupported ink {} on channel {}",
            s.ink,
            s.channel
        );
        if s.kind == 1 {
            let member = m
                .cast
                .get(&s.member)
                .context("missing bitmap cast member")?;
            let (width, height, _, _) = movie::bitmap_size(member)?;
            if s.ink != 9 {
                v.width = width;
                v.height = height;
            }
            return Ok(v);
        }
        if matches!(s.kind, 11 | 16) && m.pictures.contains_key(&s.member) {
            v.kind = 11;
            return Ok(v);
        }
        if s.kind == 16
            && let Some(bmp) = m.ole_bitmaps.get(&s.member)
        {
            [v.width, v.height] = ole_bitmap::dimensions(bmp)?;
            return Ok(v);
        }
        if s.kind == 16 {
            let c = m.cast.get(&s.member).context("missing cast member")?;
            ensure!(
                c[6] == 8,
                "unsupported cast member {} type {}",
                s.member,
                c[6]
            );
            ensure!(word(c, 0)? >= 19 && c.len() >= 25, "invalid shape");
            v.kind = match word(c, 8)? {
                1 => 2,
                2 => 3,
                3 => 4,
                4 => {
                    if c[24] == 0 {
                        5
                    } else {
                        6
                    }
                }
                k => bail!("unsupported cast shape {k}"),
            };
            v.pattern = word(c, 18)?;
            v.pen = c[23];
            if c[22] & 0x80 != 0 && v.kind <= 4 {
                v.kind += 10
            }
        }
        ensure!(
            matches!(v.kind,2..=6|12..=14),
            "unsupported sprite type {}",
            v.kind
        );
        if v.pattern > 1 && v.kind < 5 {
            v.origin = [s.rect[0].rem_euclid(8), s.rect[1].rem_euclid(8)];
        }
        Ok(v)
    }
    fn fill(self) -> Result<Style> {
        if self.pattern <= 1 {
            return Ok(Style::Color(color(self.fore, self.windows)?));
        }
        let mut tile = [0; 256];
        for i in 0..64 {
            let (x, y) = (i % 8, i / 8);
            let bit = match self.pattern {
                2 => y % 2 == 1 || (x + y) % 4 != 2,
                3 => (x + 2 * y) % 4 != 2,
                4 => (x + y) % 4 != 3,
                5 => y % 2 == 0 || x % 2 == 0,
                6 => (x + y) % 2 == 0,
                7 => x % 2 == 1,
                8 => (x + y) % 4 == 3,
                9 => x % 2 == 0 && y % 2 == 0,
                10 => (x + 2 * y) % 4 == 0,
                11 => (y % 4 == 1 && x % 4 == 2) || (y % 4 == 3 && x % 4 == 0),
                12 => (x + y) % 8 == 3,
                13 => x % 8 == y && y % 4 == 0,
                14 => x == 2 && y == 1,
                15 => false,
                16 => x % 4 == 0,
                20 => y % 4 == 1,
                n => bail!("unsupported QuickDraw pattern {n}"),
            };
            tile[4 * i..4 * i + 4].copy_from_slice(&color(
                if bit { self.fore } else { self.back },
                self.windows,
            )?);
        }
        Ok(Style::Pattern {
            source: PatternSource(Source::from_rgba(8, 8, &tile)?),
            repeat_x: true,
            repeat_y: true,
            transform: [
                1.,
                0.,
                0.,
                1.,
                -self.origin[0] as f32,
                -self.origin[1] as f32,
            ],
        })
    }
    fn draw(self, m: &Movie) -> Result<Arc<[u8]>> {
        if self.kind == 16 {
            let image = crysirror_image::decode_standard(&m.ole_bitmaps[&self.pattern])?;
            ensure!(
                [image.width, image.height] == [self.width, self.height],
                "OLE bitmap size changed"
            );
            return Ok(image.rgba.into());
        }
        if self.kind == 11 {
            return pict::picture(
                m.pictures.get(&self.pattern).context("missing PICT")?,
                self.width,
                self.height,
            );
        }
        if self.kind == 1 {
            let member = &m.cast[&self.pattern];
            let bytes = m.bitmaps.get(&self.pattern).context("missing BITD child")?;
            let mut pixels = bitmap(member, bytes, self.fore, self.back, self.ink, self.windows)?;
            if self.ink == 9 {
                let key = self
                    .pattern
                    .checked_add(1)
                    .context("mask member overflow")?;
                let mask = m.cast.get(&key).context("missing mask member")?;
                let (w, h, stride, offset) = movie::bitmap_size(mask)?;
                ensure!(
                    word(mask, 0)? < 26 || mask[31] <= 1,
                    "mask requires 1-bit BITD"
                );
                let bits = movie::unpack_bits(
                    m.bitmaps.get(&key).context("missing mask data")?,
                    stride * h as usize,
                )?;
                let (bw, bh, _, mut reg) = movie::bitmap_size(member)?;
                if (bw, bh) != (self.width, self.height) {
                    // Mask ink registers both inputs independently. Unequal
                    // sizes expose the background outside the source bitmap.
                    let mut plane = Surface::try_new(self.width as i32, self.height as i32)?;
                    let bg = color(self.back, self.windows)?;
                    for p in plane.rgba.chunks_exact_mut(4) {
                        p.copy_from_slice(&bg)
                    }
                    let dx = (plane.width - bw as i32) / 2;
                    let dy = (plane.height - bh as i32) / 2;
                    plane.raster_op_rgb(
                        [0, 0],
                        [dx, dy, bw as i32, bh as i32],
                        [bw, bh],
                        &pixels,
                        Op::Copy,
                    )?;
                    pixels = plane.rgba;
                    reg[0] += dx;
                    reg[1] += dy;
                }
                for (i, p) in pixels.chunks_exact_mut(4).enumerate() {
                    let x = (i as i32 % self.width as i32) + offset[0] - reg[0];
                    let y = (i as i32 / self.width as i32) + offset[1] - reg[1];
                    if x < 0
                        || y < 0
                        || x >= w as i32
                        || y >= h as i32
                        || bits[y as usize * stride + x as usize / 8] & (0x80 >> (x % 8)) == 0
                    {
                        p[3] = 0
                    }
                }
            }
            return Ok(pixels.into());
        }
        let mut c = Canvas2d::new(self.width, self.height)?;
        c.state.anti_alias = false;
        let (w, h) = (self.width as f32, self.height as f32);
        let p = f32::from(self.pen.max(1)).min(w.min(h));
        let r = p / 2.;
        c.state.line_width = p;
        c.state.stroke = Style::Color(color(self.fore, self.windows)?);
        if self.kind == 5 || self.kind == 6 {
            c.move_to(r, if self.kind == 5 { r } else { h - r });
            c.line_to(w - r, if self.kind == 5 { h - r } else { r });
            c.stroke();
        } else {
            let filled = self.kind < 12;
            let border = if filled {
                f32::from(self.pen.saturating_sub(1)).min(w.min(h))
            } else {
                p
            };
            let a = border / 2.;
            c.state.line_width = border;
            c.state.smoothing = false;
            match self.kind % 10 {
                2 => c.rect(a, a, w - 2. * a, h - 2. * a),
                3 => c.round_rect(
                    a,
                    a,
                    w - 2. * a,
                    h - 2. * a,
                    [8f32.min((w.min(h) - 2. * a) / 2.); 4],
                ),
                4 => c.ellipse(
                    w / 2.,
                    h / 2.,
                    w / 2. - a,
                    h / 2. - a,
                    0.,
                    0.,
                    std::f32::consts::TAU,
                    false,
                ),
                _ => unreachable!(),
            }
            if filled {
                c.state.fill = self.fill()?;
                c.fill(false);
            }
            if border > 0. {
                c.stroke()
            }
        }
        Ok(c.to_rgba().into())
    }
}
struct Image {
    pixels: Arc<[u8]>,
    path: Option<String>,
    id: u32,
}
pub struct Stage {
    tracks: media::Tracks,
    images: BTreeMap<Shape, Image>,
    tiles: BTreeMap<(usize, u16), Image>,
    shown: BTreeMap<u32, serde_json::Value>,
    frame: Option<usize>,
}
fn backdrop(m: &Movie, n: usize) -> Result<[u8; 4]> {
    if let Some(colors) = m.palettes.get(&m.frames[n].palette) {
        return Ok(colors[usize::from(m.config.background)]);
    }
    color(m.config.background, m.config.windows_palette)
}

impl Stage {
    pub fn prepare(m: &Movie, cancel: &crysirror_tasks::Cancellation) -> Result<Self> {
        color(m.config.background, m.config.windows_palette)?;
        let mut images = BTreeMap::new();
        let mut tiles = BTreeMap::<(usize, u16), Image>::new();
        let mut palette = win_ink::Palette::default();
        let mut samples = 32usize << 20;
        let mut left = 8 * 1024 * 1024u64;
        for (n, f) in m.frames.iter().enumerate() {
            cancel.check()?;
            for (index, s) in f.sprites.iter().enumerate() {
                if s.rect[2] <= 0 || s.rect[3] <= 0 {
                    continue;
                }
                if (matches!(s.kind, 7..=10 | 16) && m.fields.contains_key(&s.member))
                    || (s.kind == 16 && (m.videos.contains_key(&s.member) || m.is_link(s.member)))
                {
                    continue;
                }
                ensure!(
                    f.palette == 0
                        || m.ole_bitmaps.contains_key(&s.member)
                        || m.pictures.contains_key(&s.member),
                    "custom palette on an indexed sprite"
                );
                let shape = Shape::read(m, s)
                    .with_context(|| format!("frame {} channel {}", n + 1, s.channel))?;
                let id = (images.len() + tiles.len()) as u32 + 1;
                if let std::collections::btree_map::Entry::Vacant(slot) = images.entry(shape) {
                    left = left
                        .checked_sub(u64::from(shape.width) * u64::from(shape.height))
                        .context("Director image budget")?;
                    ensure!(id <= 2048, "Director shape count");
                    slot.insert(Image {
                        pixels: shape.draw(m)?,
                        path: None,
                        id,
                    });
                }
                let op = shape.operation(m)?;
                if op == Op::Copy {
                    continue;
                }
                // Bake only the affected sprite rectangle. Previous ink tiles
                // participate in channel order just like ordinary cast layers.
                let [x, y, w, h] = s.rect;
                let id = (images.len() + tiles.len()) as u32 + 1;
                ensure!(id <= 2048, "Director shape count");
                left = left
                    .checked_sub(w as u64 * h as u64)
                    .context("Director ink pixel budget")?;
                let mut tile = Surface::try_new(w, h)?;
                let bg = backdrop(m, n)?;
                for p in tile.rgba.chunks_exact_mut(4) {
                    p.copy_from_slice(&bg)
                }
                for prev in &f.sprites[..index] {
                    let [px, py, pw, ph] = prev.rect;
                    if pw <= 0
                        || ph <= 0
                        || px >= x + w
                        || py >= y + h
                        || px + pw <= x
                        || py + ph <= y
                    {
                        continue;
                    }
                    let (source, size) = if let Some(layer) = tiles.get(&(n, prev.channel)) {
                        (layer, [pw as u32, ph as u32])
                    } else {
                        let key = Shape::read(m, prev).context("ink over non-raster layer")?;
                        (
                            images.get(&key).context("missing ink backdrop")?,
                            [key.width, key.height],
                        )
                    };
                    let count =
                        tile.raster_op_rgb([x, y], prev.rect, size, &source.pixels, Op::Copy)?;
                    samples = samples
                        .checked_sub(count)
                        .context("Director ink sample budget")?;
                }
                if shape.windows {
                    palette.transfer(
                        &mut tile,
                        &images[&shape].pixels,
                        [shape.width, shape.height],
                        op,
                    )?;
                } else {
                    tile.raster_op_rgb(
                        [x, y],
                        s.rect,
                        [shape.width, shape.height],
                        &images[&shape].pixels,
                        op,
                    )?;
                }
                tiles.insert(
                    (n, s.channel),
                    Image {
                        pixels: tile.rgba.into(),
                        path: None,
                        id,
                    },
                );
            }
        }
        // Lingo can assign BITD members that never appear in the authored
        // Score. Use the spare portion of the same worker/pixel budget.
        if m.lingo.has_handlers() {
            for &member in m.bitmaps.keys() {
                cancel.check()?;
                if images.len() + tiles.len() >= 2048 {
                    break;
                }
                let Ok((width, height, _, _)) = movie::bitmap_size(&m.cast[&member]) else {
                    continue;
                };
                let shape = Shape {
                    kind: 1,
                    width,
                    height,
                    fore: 255,
                    back: 0,
                    pen: 0,
                    ink: 0,
                    windows: m.config.windows_palette,
                    origin: [0; 2],
                    pattern: member,
                };
                let id = (images.len() + tiles.len()) as u32 + 1;
                if let std::collections::btree_map::Entry::Vacant(slot) = images.entry(shape) {
                    let Some(remaining) = left.checked_sub(u64::from(width) * u64::from(height))
                    else {
                        continue;
                    };
                    if let Ok(pixels) = shape.draw(m) {
                        left = remaining;
                        slot.insert(Image {
                            pixels,
                            path: None,
                            id,
                        });
                    }
                }
            }
        }
        Ok(Self {
            images,
            tiles,
            tracks: Default::default(),
            shown: BTreeMap::new(),
            frame: None,
        })
    }
    pub fn invalidate(&mut self) {
        self.frame = None
    }
    fn layers(
        &mut self,
        m: &Movie,
        state: &State,
        h: &mut dyn HostServices,
        client: ClientId,
        depth: u32,
    ) -> Result<BTreeMap<u32, serde_json::Value>> {
        let n = state.frame;
        self.tracks
            .sync(m, state, h, client, self.frame.is_none(), depth)?;
        let [w, height] = m.config.size;
        let mut layers = BTreeMap::new();
        layers.insert(1,json!({"id":1,"order":[1,0],"rect":[0,0,w,height],"paint":{"kind":"solid","color":backdrop(m,n)?}}));
        for s in state.sprites(m).values() {
            if state
                .overrides
                .get(&s.channel)
                .is_some_and(|v| v.kind == Some(0))
            {
                continue;
            }
            let Some(rect) = state.rect(s) else { continue };
            let id = u32::from(s.channel) + 1;
            if s.kind == 16 && m.is_link(s.member) {
                continue;
            }
            if let Some(surface) = self.tracks.surface(s.channel) {
                layers.insert(id,json!({"id":id,"order":[id,0],"rect":rect,"paint":{"kind":"image","asset":surface}}));
                continue;
            }
            if matches!(s.kind, 7..=10 | 16)
                && let Some(field) = m.fields.get(&s.member)
            {
                let text = state
                    .fields
                    .get(&s.member)
                    .unwrap_or(&field.text)
                    .replace('\r', "\n");
                if s.ink == 0 {
                    let bg = id + 2048;
                    let member = &m.cast[&s.member];
                    let color = if word(member, 0)? >= 12 {
                        [member[14], member[16], member[18], 255]
                    } else {
                        [255; 4]
                    };
                    layers.insert(bg,json!({"id":bg,"order":[id,0],"rect":rect,"paint":{"kind":"solid","color":color}}));
                }
                if state.layouts.contains_key(&s.member) {
                    field::styled(&mut layers, h, client, state, s, rect, field, &text)?;
                    continue;
                }
                layers.insert(id,json!({"id":id,"order":[id,1],"rect":rect,"paint":{"kind":"text","text":text,"font":"default","size":state.layouts.get(&s.member).and_then(|l|l.size).unwrap_or(field.size),"color":field.color}}));
                continue;
            }
            let shape = Shape::read(m, s)?;
            let (image, width, height) = if let Some(image) = self.tiles.get_mut(&(n, s.channel)) {
                ensure!(
                    !state.overrides.iter().any(|(&k, v)| k <= s.channel
                        && (v.rect.is_some()
                            || v.member.is_some()
                            || v.hidden
                            || v.kind == Some(0))),
                    "scripted movement under destination ink"
                );
                (image, rect[2] as u32, rect[3] as u32)
            } else {
                (
                    self.images.get_mut(&shape).context("unprepared sprite")?,
                    shape.width,
                    shape.height,
                )
            };
            if image.path.is_none() {
                let path = h.upload_rgba_lease(
                    client,
                    depth * 2048 + image.id,
                    width,
                    height,
                    image.pixels.clone(),
                )?;
                image.path = Some(path.relative().to_string())
            }

            layers.insert(id,json!({"id":id,"order":[id,0],"rect":rect,"paint":{"kind":"image","asset":image.path}}));
        }
        Ok(layers)
    }

    pub fn stop(&mut self, h: &mut dyn HostServices, client: ClientId) -> Result<()> {
        self.tracks.stop(h, client)
    }
    pub fn observe(
        &self,
        m: &Movie,
        state: &mut State,
        h: &dyn HostServices,
        client: ClientId,
        active: Option<&nested::Active>,
    ) -> Result<()> {
        self.tracks.observe(m, &mut state.media, h, client)?;
        if let (Some(a), Some(clip)) = (active, state.child.as_mut()) {
            a.stage
                .observe(&a.movie, &mut clip.state, h, client, a.next.active.as_ref())?;
        }
        Ok(())
    }
    fn compose(
        &mut self,
        m: &Movie,
        state: &State,
        h: &mut dyn HostServices,
        client: ClientId,
        active: Option<&mut nested::Active>,
        depth: u32,
    ) -> Result<BTreeMap<u32, serde_json::Value>> {
        let mut layers = self.layers(m, state, h, client, depth)?;
        if let (Some(active), Some(clip)) = (active, &state.child) {
            let child = &active.movie;
            let (_, _, [x, y, w, height]) =
                nested::resolve(m, state)?.context("missing movie channel")?;
            let channel = u32::from(clip.channel) + 1;
            let [cw, ch] = child.config.size;
            let mut children = active
                .stage
                .compose(
                    child,
                    &clip.state,
                    h,
                    client,
                    active.next.active.as_mut(),
                    depth + 1,
                )?
                .into_values()
                .collect::<Vec<_>>();
            active.stage.frame = Some(clip.state.frame);
            children.sort_by_key(|l| (l["order"][0].as_i64(), l["order"][1].as_i64()));
            for (i, mut layer) in children.into_iter().enumerate() {
                let [a, b, rw, rh]: [i32; 4] = serde_json::from_value(layer["rect"].clone())?;
                let sx = |n: i64| i64::from(x) + n * i64::from(w) / i64::from(cw);
                let sy = |n: i64| i64::from(y) + n * i64::from(height) / i64::from(ch);
                let (a, b) = (i64::from(a), i64::from(b));
                let rect: [i32; 4] = [
                    sx(a).try_into()?,
                    sy(b).try_into()?,
                    (sx(a + i64::from(rw)) - sx(a)).try_into()?,
                    (sy(b + i64::from(rh)) - sy(b)).try_into()?,
                ];
                if rect[2] <= 0 || rect[3] <= 0 {
                    continue;
                }
                let id = 500_000 + i as u32;
                layer["id"] = json!(id);
                layer["order"] = json!([channel, i]);
                layer["rect"] = json!(rect);
                if let Some(size) = layer["paint"]["size"].as_f64() {
                    layer["paint"]["size"] = json!(
                        (size * f64::from(height) / f64::from(ch))
                            .round()
                            .clamp(1.0, 65535.0) as u16
                    );
                }
                ensure!(layers.insert(id, layer).is_none(), "nested layer collision");
            }
        }
        Ok(layers)
    }
    pub fn present(
        &mut self,
        m: &Movie,
        state: &State,
        h: &mut dyn HostServices,
        client: ClientId,
        active: Option<&mut nested::Active>,
    ) -> Result<()> {
        let n = state.frame;
        if self.frame == Some(n) && !state.changed {
            return Ok(());
        }
        let layers = self.compose(m, state, h, client, active, 0)?;
        let mut ops = vec![];
        for (id, layer) in &layers {
            if self.frame.is_none() || self.shown.get(id) != Some(layer) {
                ops.push(json!({"op":"put","layer":layer}))
            }
        }
        for id in self.shown.keys() {
            if !layers.contains_key(id) {
                ops.push(json!({"op":"remove","id":id}))
            }
        }
        if !ops.is_empty() {
            h.submit_engine(client, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
        }
        self.shown = layers;
        self.frame = Some(n);
        Ok(())
    }
}

#[test]
fn color_planes_padding_and_keyed_ink() -> Result<()> {
    let decode = |depth: u8, stride: u16, src: &[u8], ink: u8| -> Result<Vec<u8>> {
        let mut member = [0; 36];
        member[6] = 1;
        member[31] = depth;
        for (p, v) in [(0, 30), (8, stride), (14, 1), (16, 2)] {
            member[p..p + 2].copy_from_slice(&v.to_be_bytes())
        }
        bitmap(&member, src, 255, 0, ink, false)
    };
    assert_eq!(
        decode(32, 8, &[7, 0, 0, 12, 23, 34, 45, 56, 67], 0)?,
        [12, 34, 56, 255, 23, 45, 67, 255]
    );
    assert_eq!(
        decode(16, 4, &[0x7c, 0, 3, 224], 0)?,
        [255, 0, 0, 255, 0, 255, 0, 255]
    );
    assert_eq!(
        decode(8, 2, &[0, 215], 36)?,
        [255, 255, 255, 0, 238, 0, 0, 255]
    );
    assert_eq!(
        decode(4, 2, &[0x2f, 0xff], 0)?,
        [255, 230, 0, 255, 0, 0, 0, 255]
    );
    assert_eq!(
        decode(2, 2, &[0x60, 0xff], 0)?,
        [163, 163, 163, 255, 101, 101, 101, 255]
    );
    assert!(decode(32, 4, &[0; 4], 0).is_err());
    Ok(())
}

#[test]
fn system_windows_palette_and_monochrome_inks() -> Result<()> {
    assert_eq!(windows_color(1), [0, 255, 255, 255]);
    assert_eq!(windows_color(109), [102, 255, 204, 255]);
    assert_eq!(windows_color(215), [144, 0, 0, 255]);
    assert_eq!(windows_color(255), [0, 0, 0, 255]);
    let mut member = [0; 30];
    member[6] = 1;
    for (p, v) in [(0, 24u16), (8, 1), (14, 1), (16, 2)] {
        member[p..p + 2].copy_from_slice(&v.to_be_bytes());
    }
    let decoded = |ink| bitmap(&member, &[128], 6, 5, ink, true);
    assert_eq!(decoded(1)?, [255, 0, 0, 255, 0, 0, 0, 0]);
    assert_eq!(decoded(5)?, [0, 0, 0, 0, 255, 0, 0, 255]);
    assert_eq!(decoded(3)?, [0, 255, 0, 255, 0, 0, 0, 0]);
    assert_eq!(decoded(7)?, [0, 0, 0, 0, 0, 255, 0, 255]);
    assert_eq!(decoded(2)?, [0, 0, 0, 255, 255, 255, 255, 255]);
    Ok(())
}

#[test]
#[ignore = "requires external Windows Director ink movies"]
fn windows_ink_channels() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    for name in ["INK1B-1.DIR", "INK1B-2.DIR", "INK8B-1.DIR", "INK8B-2.DIR"] {
        let bytes = std::fs::read(root.join("D4-win").join(name))?;
        let cancel = crysirror_tasks::Cancellation::default();
        let mut m = Movie::load(&*crysirror_resource::io::memory(bytes), &cancel)?;
        m.name = name.into();
        let stage = Stage::prepare(&m, &cancel).context(name.to_owned())?;
        let f = &m.frames[0];
        assert_eq!(f.sprites.len(), 19);
        let mask = Shape::read(&m, &f.sprites[10])?;
        let mask_pixels = &stage.images[&mask].pixels;
        assert!(mask_pixels.chunks_exact(4).any(|px| px[3] == 0));
        assert!(mask_pixels.chunks_exact(4).any(|px| px[3] == 255));
        let s = &f.sprites[3];
        let src = Shape::read(&m, s)?;
        let tile = &stage.tiles[&(0, s.channel)];
        let under = &stage.images[&Shape::read(&m, &f.sprites[0])?].pixels[..4];
        assert_eq!(under, [144, 0, 0, 255]);
        for (pixel, source) in tile
            .pixels
            .chunks_exact(4)
            .zip(stage.images[&src].pixels.chunks_exact(4))
        {
            let index = match &source[..3] {
                [0, 0, 0] => 255,
                [255, 255, 255] => 0,
                [102, 255, 204] => 109,
                _ => panic!("unexpected source"),
            };
            assert_eq!(pixel, windows_color(215 ^ index), "{name}");
        }
        let mut state = State::default();
        assert_eq!(
            state.builtin(&m, "moviename", &[])?,
            lingo::Value::Text(name.into())
        );
        state.advance(&m, 0, InputFrame::default(), &mut 50_000)?;
        // This negative test deliberately parses the movie without SHARED.DIR.
        // Do not silently swallow its callback or mark the script as passing.
        let error = state
            .advance(&m, 1000, InputFrame::default(), &mut 50_000)
            .unwrap_err();
        assert!(format!("{error:#}").contains("utbegintest"), "{error:#}");
    }
    Ok(())
}
