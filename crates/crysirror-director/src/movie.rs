// SPDX-License-Identifier: MPL-2.0
//! Director 4–10. Only the container changes endian on Windows. The movie
//! structures and Lingo operands inside it still use network byte order.
pub mod save;
use super::*;
use crysirror_core::service::AssetReader;
use crysirror_resource::io::read_exact_at;

pub fn slice(b: &[u8], off: usize, len: usize) -> Result<&[u8]> {
    b.get(off..)
        .and_then(|s| s.get(..len))
        .context("truncated Director record")
}
pub fn word(b: &[u8], p: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(slice(b, p, 2)?.try_into()?))
}
pub fn long(b: &[u8], p: usize) -> Result<usize> {
    Ok(u32::from_be_bytes(slice(b, p, 4)?.try_into()?) as usize)
}
#[derive(Clone, Copy)]
struct Chunk {
    tag: [u8; 4],
    pos: u64,
    len: usize,
}
struct Index<'a> {
    source: &'a dyn AssetReader,
    chunks: Vec<Chunk>,
    le: bool,
    end: u64,
    start: u64,
}
impl<'a> Index<'a> {
    fn open(source: &'a dyn AssetReader) -> Result<Option<Self>> {
        let length = source.len()?;
        if length < 32 {
            return Ok(None);
        }
        let mut head = [0; 32];
        read_exact_at(source, 0, &mut head)?;
        let mut start = 0;
        let mut end = length;
        let projector = &head[..2] == b"MZ";
        if projector {
            // Windows projectors store a LE pointer to the projector header in
            // the last word. Never search executable code for magic strings.
            let mut footer = [0; 4];
            read_exact_at(source, length - 4, &mut footer)?;
            let off = u64::from(u32::from_le_bytes(footer));
            if off < 32 || off + 8 > length - 4 {
                return Ok(None);
            }
            let mut pj = [0; 8];
            read_exact_at(source, off, &mut pj)?;
            if !matches!(&pj[..4], b"PJ93" | b"59JP" | b"00JP" | b"10JP") {
                return Ok(None);
            }
            start = u64::from(u32::from_le_bytes(pj[4..].try_into()?));
            if start < 32 || start + 32 > length - 4 {
                return Ok(None);
            }
            read_exact_at(source, start, &mut head)?;
        } else if head[0] == 0 && (1..=63).contains(&head[1]) && length >= 160 {
            let mut mac = [0; 128];
            read_exact_at(source, 0, &mut mac)?;
            if !matches!(
                &mac[65..69],
                b"MV93"
                    | b"MD93"
                    | b"MC93"
                    | b"MP93"
                    | b"MV95"
                    | b"MV97"
                    | b"MV07"
                    | b"MV08"
                    | b"MV85"
            ) {
                return Ok(None);
            }
            start = 128;
            end = start + long(&mac, 83)? as u64;
            ensure!(end <= length, "MacBinary data fork truncated");
            read_exact_at(source, start, &mut head)?;
        }
        Self::open_map(source, start, end, head, projector, true)
    }
    fn open_map(
        source: &'a dyn AssetReader,
        start: u64,
        mut end: u64,
        head: [u8; 32],
        projector: bool,
        allow_application: bool,
    ) -> Result<Option<Self>> {
        let application = matches!(&head[8..12], b"APPL" | b"LPPA");
        if application && !allow_application {
            return Ok(None);
        }
        let le = match (&head[..4], &head[8..12], &head[12..16]) {
            (b"RIFX", b"MV93" | b"APPL", b"imap") => false,
            (b"XFIR", b"39VM" | b"LPPA", b"pami") => true,
            _ => return Ok(None),
        };
        let num = |b: &[u8], p| -> Result<u32> {
            let mut x: [u8; 4] = slice(b, p, 4)?.try_into()?;
            if le {
                x.reverse()
            }
            Ok(u32::from_be_bytes(x))
        };
        let tag = |b: &[u8]| -> Result<[u8; 4]> {
            let mut t: [u8; 4] = slice(b, 0, 4)?.try_into()?;
            if le {
                t.reverse()
            }
            Ok(t)
        };
        let declared = start + 8 + u64::from(num(&head, 4)?);
        // RIFF rounds odd payloads up to even length. The final physical
        // padding byte can be absent; individual chunks remain strictly bounded.
        ensure!(
            declared <= end || (end % 2 == 1 && declared == end + 1),
            "Director movie exceeds data fork"
        );
        end = end.min(declared);
        let mut base = start;
        let rel = u64::from(num(&head, 24)?);
        if projector && rel >= start + 32 && rel + 32 <= end {
            let mut magic = [0; 4];
            read_exact_at(source, rel, &mut magic)?;
            if tag(&magic)? == *b"mmap" {
                base = 0;
            }
        }
        let at = base + rel;
        ensure!(at >= start + 32 && at + 32 <= end, "mmap outside movie");
        let mut hdr = [0; 32];
        read_exact_at(source, at, &mut hdr)?;
        ensure!(tag(&hdr)? == *b"mmap", "missing mmap");
        let short = |p| -> Result<u64> {
            let mut v: [u8; 2] = slice(&hdr, p, 2)?.try_into()?;
            if le {
                v.reverse()
            }
            Ok(u16::from_be_bytes(v).into())
        };
        let offset = short(8)?;
        let stride = short(10)?;
        let count = num(&hdr, 16)?;
        ensure!(
            offset >= 24
                && (20..=64).contains(&stride)
                && count <= 65536
                && count <= num(&hdr, 12)?,
            "invalid director map"
        );
        let size = stride * u64::from(count);
        ensure!(
            offset + size <= u64::from(num(&hdr, 4)?) && at + 8 + offset + size <= end,
            "truncated mmap"
        );
        let mut table = vec![0; size as usize];
        read_exact_at(source, at + 8 + offset, &mut table)?;
        let mut chunks = Vec::with_capacity(count as usize);
        for e in table.chunks_exact(stride as usize) {
            chunks.push(Chunk {
                tag: tag(e)?,
                pos: base + u64::from(num(e, 8)?),
                len: num(e, 4)? as usize,
            })
        }
        if application {
            // APPL "File" entries point directly at a nested RIFX header.
            // Do not run the projector or load executable Xtra subfiles.
            for file in chunks.iter().filter(|c| &c.tag == b"File").take(256) {
                ensure!(
                    file.pos >= start + 32 && file.pos + 32 <= end,
                    "invalid APPL subfile"
                );
                let mut nested = [0; 32];
                read_exact_at(source, file.pos, &mut nested)?;
                if let Some(movie) = Self::open_map(source, file.pos, end, nested, true, false)? {
                    return Ok(Some(movie));
                }
            }
            return Ok(None);
        }
        Ok(Some(Self {
            source,
            chunks,
            le,
            end,
            start,
        }))
    }
    fn read(&self, c: Chunk, max: usize) -> Result<Vec<u8>> {
        ensure!(
            c.pos >= self.start && c.len <= max && c.pos + 8 + c.len as u64 <= self.end,
            "invalid {:?} length {}",
            c.tag,
            c.len
        );
        let mut head = [0; 8];
        read_exact_at(self.source, c.pos, &mut head)?;
        if self.le {
            head[..4].reverse();
            head[4..].reverse()
        }
        ensure!(
            head[..4] == c.tag && long(&head, 4)? == c.len,
            "mmap chunk header mismatch at {}",
            c.pos
        );
        let mut data = vec![0; c.len];
        read_exact_at(self.source, c.pos + 8, &mut data)?;
        Ok(data)
    }
    fn find(&self, t: &[u8; 4]) -> Option<Chunk> {
        self.chunks.iter().copied().find(|c| &c.tag == t)
    }
    fn get(&self, t: &[u8; 4], max: usize) -> Result<Vec<u8>> {
        self.read(
            self.find(t)
                .with_context(|| format!("missing {}", String::from_utf8_lossy(t)))?,
            max,
        )
    }
    fn by_id(&self, n: usize, tag: &[u8; 4], max: usize) -> Result<Vec<u8>> {
        let c = *self.chunks.get(n).context("invalid movie chunk id")?;
        ensure!(
            &c.tag == tag,
            "chunk {n} is not {}",
            String::from_utf8_lossy(tag)
        );
        self.read(c, max)
    }
    fn settings(&self) -> Result<Vec<u8>> {
        self.read(
            self.find(b"DRCF")
                .or_else(|| self.find(b"VWCF"))
                .context("missing movie config")?,
            4096,
        )
    }
    fn config(&self) -> Result<ConfigData> {
        let b = self.settings()?;
        let version = word(&b, 36)?;
        ensure!(
            (0x45b..0x781).contains(&version),
            "unsupported Director version {version:#x}"
        );
        let span = |p| -> Result<u32> {
            let size = word(&b, p + 4)? as i16 as i32 - word(&b, p)? as i16 as i32;
            ensure!((1..=4096).contains(&size), "invalid stage dimension");
            Ok(size as u32)
        };
        let size = [span(6)?, span(4)?];
        let fps = word(&b, 54)?;
        ensure!(
            (1..=120).contains(&fps),
            "invalid Director frame rate {fps}"
        );
        Ok(ConfigData {
            version,
            size,
            background: word(&b, 26)?.try_into()?,
            windows_palette: version < 0x4b1 && b.len() >= 72 && word(&b, 70)? as i16 == -100,
            first: word(&b, 12)?,
            fps,
        })
    }
}
pub fn probe(source: &dyn AssetReader) -> Result<Option<[u32; 2]>> {
    let Some(index) = Index::open(source)? else {
        return Ok(None);
    };
    if index.find(b"VWSC").is_none()
        || (index.find(b"VWCF").is_none() && index.find(b"DRCF").is_none())
    {
        return Ok(None);
    }
    Ok(Some(index.config()?.size))
}
pub struct ConfigData {
    pub version: u16,
    pub size: [u32; 2],
    pub background: u8,
    pub windows_palette: bool,
    pub first: u16,
    pub fps: u16,
}
pub struct Frame {
    pub sprites: Vec<Sprite>,
    pub action: u16,
    pub span: u32,
    pub tempo: u8,
    pub tempo_cue: u16,
    pub palette: u16,
    pub cached_fps: u8,
    pub sounds: [u16; 2],
}
#[derive(Clone, Copy, Debug)]
pub struct Sprite {
    pub channel: u16,
    pub kind: u8,
    pub ink: u8,
    pub fore: u8,
    pub back: u8,
    pub pen: u8,
    pub editable: bool,
    pub member: u16,
    pub rect: [i32; 4],
    pub script: u16,
    pub span: u32,
}
pub struct Movie {
    pub name: String,
    pub has_links: bool,
    pub config: ConfigData,
    pub frames: Vec<Frame>,
    pub cast: BTreeMap<u16, Vec<u8>>,
    pub lingo: lingo::Scripts,
    pub sounds: BTreeMap<u16, media::Sound>,
    pub videos: BTreeMap<u16, String>,
    pub fields: BTreeMap<u16, field::Field>,
    pub pictures: BTreeMap<u16, Vec<u8>>,
    pub ole_bitmaps: BTreeMap<u16, Vec<u8>>,
    pub palettes: BTreeMap<u16, Vec<[u8; 4]>>,
    pub bitmaps: BTreeMap<u16, Vec<u8>>,
    pub behaviors: BTreeMap<u32, Vec<u16>>,
    pub labels: BTreeMap<String, u16>,
    pub id: String,
}
impl Movie {
    pub fn is_link(&self, id: u16) -> bool {
        self.cast.get(&id).is_some_and(|b| b[6] == 9)
    }
    pub fn member_by_name(&self, name: &str) -> Option<u16> {
        self.cast.iter().find_map(|(&id, b)| {
            let info = slice(b, 6 + usize::from(word(b, 0).ok()?), long(b, 2).ok()?).ok()?;
            (!name.is_empty() && media::string(info, 1).is_ok_and(|v| v.eq_ignore_ascii_case(name)))
                .then_some(id)
        })
    }

    pub fn can_copy_palette(&self, src: u16, dst: u16) -> bool {
        self.palettes.contains_key(&src)
            && src != dst
            && self.cast.get(&dst).is_some_and(|b| matches!(b[6], 4 | 13))
            && !self
                .frames
                .iter()
                .any(|f| f.palette == dst || f.sprites.iter().any(|s| s.member == dst))
    }

    pub fn load(source: &dyn AssetReader, cancel: &crysirror_tasks::Cancellation) -> Result<Self> {
        let index = Index::open(source)?.context("expected Director MV93")?;
        let config = index.config()?;
        let score = index.get(b"VWSC", 16 << 20)?;
        let (mut frames, behaviors) = score_data(&score)?;
        let mut identity = blake3::Hasher::new();
        identity.update(&score);
        identity.update(&index.settings()?);
        let mut cast = BTreeMap::new();
        let mut code = Vec::new();
        let mut script_ids = BTreeMap::new();
        let mut pictures = BTreeMap::new();
        let mut ole_bitmaps = BTreeMap::new();
        let mut palettes = BTreeMap::new();
        let mut bitmaps = BTreeMap::new();
        let mut fields = BTreeMap::new();
        let mut videos = BTreeMap::new();
        let mut sounds = BTreeMap::new();
        let mut pcm_budget = 32 << 20;
        let mut children = BTreeMap::new();
        if let Some(key) = index.find(b"KEY*") {
            let mut table = index.read(key, 1 << 20)?;
            if word(&table, 2)? == 0x0c00 {
                table[2..4].reverse();
                for w in table[4..].chunks_exact_mut(4) {
                    w.reverse()
                }
            }
            ensure!(word(&table, 2)? == 12, "invalid KEY* stride");
            let count = long(&table, 8)?;
            ensure!(count <= 65536, "KEY* entry limit");
            for entry in slice(&table, 12, count * 12)?.chunks_exact(12) {
                let tag: [u8; 4] = entry[8..].try_into()?;
                if matches!(
                    &tag,
                    b"BITD" | b"PICT" | b"OLED" | b"CLUT" | b"STXT" | b"snd " | b"SND "
                ) {
                    children.insert((long(entry, 4)?, tag), long(entry, 0)?);
                }
            }
        }
        let mut left = 16 << 20;
        if let Some(c) = index.find(b"CAS*") {
            let slots = index.read(c, 65536 * 4)?;
            ensure!(slots.len() % 4 == 0, "cast list alignment");
            for (i, v) in slots.chunks_exact(4).enumerate() {
                let id = long(v, 0)?;
                if id == 0 {
                    continue;
                }
                cancel.check()?;
                let key = config
                    .first
                    .checked_add(i as u16)
                    .context("cast id overflow")?;
                let b = index.by_id(id, b"CASt", left)?;
                ensure!(b.len() >= 7, "truncated cast member");
                left -= b.len();
                // D5+ places the info dictionary before the type-specific
                // bytes. Normalize the latter to the legacy view once.
                let b = if config.version >= 0x4b1 {
                    let ty = u8::try_from(long(&b, 0)?)?;
                    let info = long(&b, 4)?;
                    let len = long(&b, 8)?;
                    let payload = slice(&b, 12 + info, len)?;
                    let mut member = Vec::with_capacity(8 + len);
                    member.extend(u16::try_from(len + 2)?.to_be_bytes());
                    member.extend((info as u32).to_be_bytes());
                    member.extend([ty, 0]);
                    member.extend(payload);
                    member.extend(slice(&b, 12, info)?);
                    member
                } else {
                    b
                };
                identity.update(&key.to_be_bytes());
                identity.update(&b);
                if b[6] == 10
                    && frames
                        .iter()
                        .any(|f| f.sprites.iter().any(|s| s.kind == 16 && s.member == key))
                {
                    videos.insert(key, media::linked_path(&b)?);
                }
                for tag in [
                    *b"BITD", *b"PICT", *b"OLED", *b"CLUT", *b"STXT", *b"snd ", *b"SND ",
                ] {
                    let Some(&child) = children.get(&(id, tag)) else {
                        continue;
                    };
                    let raw = index.by_id(child, &tag, left)?;
                    left -= raw.len();
                    identity.update(&raw);
                    match (&tag, b[6]) {
                        (b"OLED", 13)
                            if frames.iter().any(|f| {
                                f.sprites.iter().any(|s| s.member == key && s.kind == 16)
                            }) =>
                        {
                            ole_bitmaps.insert(key, ole_bitmap::extract(&raw)?);
                        }
                        (b"CLUT", 4) if raw.len() == 256 * 6 => {
                            palettes.insert(
                                key,
                                raw.chunks_exact(6)
                                    .map(|p| [p[0], p[2], p[4], 255])
                                    .collect(),
                            );
                        }
                        (b"PICT", 5) => {
                            pictures.insert(key, raw);
                        }
                        (b"BITD", 1) => {
                            bitmaps.insert(key, raw);
                        }
                        (b"STXT", 3 | 7) => {
                            fields.insert(key, field::Field::read(&raw)?);
                        }
                        (b"snd " | b"SND ", 6)
                            if frames.iter().any(|f| f.sounds.contains(&key)) =>
                        {
                            sounds.insert(key, media::sound(&raw, &mut pcm_budget)?);
                        }
                        _ => {}
                    }
                }
                if b[6] == 11 && long(&b, 2)? >= 20 {
                    let script = long(&b, 6 + word(&b, 0)? as usize + 16)?;
                    if script != 0 {
                        ensure!(
                            script_ids.insert(script, key).is_none(),
                            "duplicate cast script id"
                        );
                    }
                }
                cast.insert(key, b);
            }
        }
        for frame in &frames {
            ensure!(
                frame.palette == 0 || palettes.contains_key(&frame.palette),
                "missing or unsupported CLUT {}",
                frame.palette
            );
        }
        // Bitmap locations are registration points; QuickDraw coordinates
        // are already top-left. Share this adjustment with hit testing.
        for sprite in frames.iter_mut().flat_map(|f| &mut f.sprites) {
            if sprite.kind == 16
                && cast
                    .get(&sprite.member)
                    .is_some_and(|c| matches!(c[6], 9 | 13))
            {
                sprite.rect[0] -= sprite.rect[2] / 2;
                sprite.rect[1] -= sprite.rect[3] / 2;
            }
            if sprite.kind == 1 && fields.contains_key(&sprite.member) {
                sprite.kind = 7;
            }
            if matches!(sprite.kind, 1 | 16)
                && let Some(member) = cast.get(&sprite.member)
                && member[6] == 1
            {
                sprite.kind = 1;
                let (width, height, _, reg) = bitmap_size(member)?;
                if sprite.ink == 9 {
                    // Mask ink centers the unscaled bitmap on the sprite's plane.
                    sprite.rect[0] -= reg[0] + (sprite.rect[2] - width as i32) / 2;
                    sprite.rect[1] -= reg[1] + (sprite.rect[3] - height as i32) / 2;
                } else {
                    sprite.rect[0] -=
                        (i64::from(reg[0]) * i64::from(sprite.rect[2]) / i64::from(width)) as i32;
                    sprite.rect[1] -=
                        (i64::from(reg[1]) * i64::from(sprite.rect[3]) / i64::from(height)) as i32;
                }
            }
        }
        let mut names = vec![];
        if let Some(c) = index.find(b"Lctx").or_else(|| index.find(b"LctX")) {
            let ctx = index.read(c, 1 << 20)?;
            let n = long(&ctx, 8)?;
            let table = word(&ctx, 16)? as usize;
            ensure!(n <= 4096 && word(&ctx, 18)? == 12, "unsupported Lctx");
            let strings = index.by_id(long(&ctx, 32)?, b"Lnam", 1 << 20)?;
            identity.update(&strings);
            names = lingo::names(&strings)?;
            let mut visited = std::collections::BTreeSet::new();
            for (slot, entry) in slice(&ctx, table, n * 12)?.chunks_exact(12).enumerate() {
                cancel.check()?;
                let id = long(entry, 4)?;
                if id == 0 || id == u32::MAX as usize {
                    continue;
                }
                ensure!(visited.insert(id), "duplicate script chunk");
                let b = index.by_id(id, b"Lscr", left)?;
                left -= b.len();
                identity.update(&b);
                code.push((script_ids.get(&(slot + 1)).copied(), b));
            }
        } else {
            ensure!(
                index.find(b"Lscr").is_none() && !cast.values().any(|c| c[6] == 11),
                "missing Lingo context"
            )
        }
        let mut labels = BTreeMap::new();
        if let Some(c) = index.find(b"VWLB") {
            let b = index.read(c, 1 << 20)?;
            identity.update(&b);
            if !b.is_empty() {
                let n = word(&b, 0)? as usize;
                let pos = 2 + 4 * (n + 1);
                for i in 0..n {
                    let frame = word(&b, 2 + 4 * i)?;
                    let a = word(&b, 4 + 4 * i)? as usize;
                    let end = word(&b, 8 + 4 * i)? as usize;
                    ensure!(a <= end, "marker offsets");
                    let name = lingo::decode(slice(&b, pos + a, end - a)?);
                    labels.insert(
                        name.lines()
                            .next()
                            .unwrap_or("")
                            .split('\r')
                            .next()
                            .unwrap()
                            .to_ascii_lowercase(),
                        frame,
                    );
                }
            }
        }
        let mut lingo = lingo::Scripts::parse(names, code, &cast, config.version)?;
        lingo.windows = index.le;
        Ok(Self {
            name: String::new(),
            has_links: cast.values().any(|b| b[6] == 9),
            config,
            frames,
            behaviors,
            cast,
            pictures,
            ole_bitmaps,
            palettes,
            bitmaps,
            sounds,
            videos,
            fields,
            lingo,
            labels,
            id: identity.finalize().to_hex().to_string(),
        })
    }
}
// D6+ puts the Score and sprite spans into a directory of slices.
// Each nonzero span index references a descriptor followed by its behaviors.
fn score_data(b: &[u8]) -> Result<(Vec<Frame>, BTreeMap<u32, Vec<u16>>)> {
    let mut behaviors = BTreeMap::new();
    if long(b, 4)? != 0xfffffffd {
        return Ok((frames(b)?, behaviors));
    }
    let n = long(b, 16)?;
    ensure!((2..=65536).contains(&n), "score directory limit");
    let body = slice(b, 24 + n * 4, long(b, 20)?)?;
    let section = |i: usize| -> Result<&[u8]> {
        let start = long(b, 24 + i * 4)?;
        let end = long(b, 28 + i * 4)?;
        slice(
            body,
            start,
            end.checked_sub(start).context("invalid score offsets")?,
        )
    };
    let frames = frames(section(0)?)?;
    let mut total = 0;
    for span in frames
        .iter()
        .flat_map(|f| std::iter::once(f.span).chain(f.sprites.iter().map(|s| s.span)))
    {
        if span == 0 || behaviors.contains_key(&span) {
            continue;
        }
        ensure!((span as usize) < n - 2, "sprite span outside directory");
        let actions = section(span as usize + 1)?;
        ensure!(
            actions.len() % 8 == 0 && actions.len() <= 8 * 128,
            "invalid span behavior list"
        );
        total += actions.len();
        ensure!(total <= 1 << 20, "behavior budget");
        let mut ids = Vec::new();
        for entry in actions.chunks_exact(8) {
            ensure!(
                word(entry, 0)? <= 1 && long(entry, 4)? == 0,
                "external behavior or initializer"
            );
            ids.push(word(entry, 2)?);
        }
        behaviors.insert(span, ids);
    }
    Ok((frames, behaviors))
}
fn frames(b: &[u8]) -> Result<Vec<Frame>> {
    let size = long(b, 0)?;
    let mut p = long(b, 4)?;
    ensure!(
        p >= 20 && p <= size && size <= b.len(),
        "invalid Score size"
    );
    let ver = word(b, 12)?;
    let stride = word(b, 14)? as usize;
    let main = match (ver, stride) {
        (4, 20) => 40,
        (7, 24) => 48,
        (11, 24) => 144,
        (13, 48) => 288,
        _ => bail!("unsupported Score {ver}/{stride}"),
    };
    let channels = word(b, 16)? as usize;
    ensure!((1..=1024).contains(&channels), "invalid channel count");
    let mut data = vec![0; main + channels * stride];
    let mut out = Vec::new();
    let mut total = 0;
    let mut cached_fps = 0;
    while p < size {
        let len = word(b, p)? as usize;
        if len == 0 && p + 2 == size {
            break;
        }
        ensure!(
            len >= 2 && len <= size - p && out.len() < 65535,
            "invalid frame length"
        );
        let end = p + len;
        p += 2;
        while p < end {
            let count = word(b, p)? as usize;
            let start = word(b, p + 2)? as usize;
            p += 4;
            ensure!(
                p + count <= end && start + count <= data.len(),
                "score delta outside frame"
            );
            data[start..start + count].copy_from_slice(slice(b, p, count)?);
            p += count;
        }
        let mut sprites = vec![];
        for (i, r) in data[main..].chunks_exact(stride).enumerate() {
            let kind = if ver == 4 { r[1] } else { r[0] };
            if kind == 16 && ver >= 11 && word(r, 6)? == 0 {
                continue;
            }
            if kind == 0 {
                continue;
            }
            let x = |n| word(r, n).unwrap() as i16 as i32;
            let y = if ver == 4 { 8 } else { 12 };
            let rect = [x(y + 2), x(y), x(y + 6), x(y + 4)];
            if (rect[2] <= 0 || rect[3] <= 0) && (ver < 11 || long(r, 8)? == 0) {
                continue;
            }
            total += 1;
            ensure!(total <= 300000, "Score sprite budget");
            ensure!(
                r[y + if ver == 4 { 11 } else { 9 }] == 0
                    && r[if ver == 4 { 18 } else { 20 }] & 0x80 == 0,
                "unsupported blend or movable sprite at frame {}",
                out.len() + 1
            );
            sprites.push(Sprite {
                channel: i as u16 + 1,
                kind,
                ink: r[if ver == 4 { 5 } else { 1 }] & 127,
                fore: r[if ver == 7 { 10 } else { 2 }],
                back: r[if ver == 7 { 11 } else { 3 }],
                editable: r[if ver == 4 { 18 } else { 20 }] & 0x40 != 0,
                pen: r[if ver == 4 { 4 } else { 22 }],
                member: word(r, if ver == 7 { 4 } else { 6 })?,
                rect,
                script: match ver {
                    4 => word(r, 16)?,
                    7 => word(r, 8)?,
                    _ => 0,
                },
                span: if ver >= 11 { long(r, 8)? as u32 } else { 0 },
            });
        }
        let (sound1, sound2, transition, palette, tempo) = match ver {
            4 => (6, 8, u16::from(data[5]), 20, 4),
            7 => (6, 10, word(&data, 14)?, 26, 21),
            _ => (
                4 * stride + 2,
                3 * stride + 2,
                word(&data, 2 * stride + 2)?,
                5 * stride + 2,
                stride + 6,
            ),
        };
        let palette_id = word(&data, palette)?;
        ensure!(
            transition == 0
                && (palette_id == 0
                    || (ver == 7
                        && word(&data, 24)? == 1
                        && data[29] == 0
                        && word(&data, 32)? <= 1)),
            "unsupported transition or palette cue at frame {}",
            out.len() + 1
        );
        if (1..=120).contains(&data[tempo]) {
            cached_fps = data[tempo]
        }
        out.push(Frame {
            cached_fps,
            sprites,
            sounds: [word(&data, sound1)?, word(&data, sound2)?],
            span: if ver >= 11 { long(&data, 4)? as u32 } else { 0 },
            action: word(&data, if ver == 4 { 16 } else { 2 })?,
            tempo: data[tempo],
            palette: palette_id,
            tempo_cue: if ver >= 11 {
                word(&data, stride + 4)?
            } else {
                0
            },
        });
    }
    ensure!(!out.is_empty(), "empty Director Score");
    Ok(out)
}

pub fn bitmap_size(member: &[u8]) -> Result<(u32, u32, usize, [i32; 2])> {
    let n = word(member, 0)? as usize;
    ensure!(
        n >= 24 && member.len() >= 6 + n && member[6] == 1,
        "invalid bitmap member"
    );
    let v = |p| word(member, p).map(|x| i32::from(x as i16));
    let width = v(16)? - v(12)?;
    let height = v(14)? - v(10)?;
    let depth = if n >= 26 { member[31] } else { 1 };
    let depth = depth.max(1);
    ensure!(
        matches!(depth, 1 | 2 | 4 | 8 | 16 | 32),
        "unsupported BITD depth {depth}"
    );
    let stride = (word(member, 8)? & 0x3fff) as usize;
    ensure!(
        (1..=4096).contains(&width)
            && (1..=4096).contains(&height)
            && stride * 8 >= width as usize * depth as usize
            && stride * height as usize <= 32 << 20,
        "invalid bitmap bounds"
    );
    Ok((
        width as u32,
        height as u32,
        stride,
        [v(28)? - v(12)?, v(26)? - v(10)?],
    ))
}
// A run may cross scanlines. Director uses 0x80 for a 129-byte run.
pub fn unpack_bits(src: &[u8], size: usize) -> Result<std::borrow::Cow<'_, [u8]>> {
    if src.len() == size {
        return Ok(src.into());
    }
    let mut out = Vec::with_capacity(size);
    let mut p = 0;
    while p < src.len() {
        let tag = usize::from(src[p]);
        p += 1;
        if tag < 128 {
            let len = tag + 1;
            ensure!(len <= size - out.len(), "BITD literal overflow");
            out.extend_from_slice(slice(src, p, len)?);
            p += len;
        } else {
            let len = 257 - tag;
            ensure!(len <= size - out.len(), "BITD run overflow");
            out.resize(out.len() + len, slice(src, p, 1)?[0]);
            p += 1;
        }
    }
    ensure!(out.len() == size, "short BITD data");
    Ok(out.into())
}
