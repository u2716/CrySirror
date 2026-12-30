// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::service::ClientStorage;

pub(crate) struct Counter {
    pub initial: i32,
    pub min: i32,
    pub max: i32,
    pub shared: bool,
}
#[derive(Debug)]
pub(crate) struct Link {
    pub caption: String,
    pub target: String,
    pub condition: Option<(String, i32)>,
}
impl Link {
    pub fn enabled(&self, values: &Map<i32>) -> bool {
        self.condition
            .as_ref()
            .is_none_or(|(name, n)| values.get(name).is_some_and(|v| v >= n))
    }
}
pub(crate) struct Node {
    pub ops: Vec<Op>,
    pub mode: u8,
    pub links: Vec<Link>,
}
pub(crate) struct Window {
    pub file: String,
    pub vert: u8,
    pub horiz: u8,
    /// Absolute left, top, right and bottom, independent of the bitmap anchor.
    pub bounds: [i32; 4],
}
pub(crate) struct Book {
    pub windows: Map<Window>,
    pub numbering: u8,
    pub revision: String,
    pub version: u8,
    pub first: String,
    pub title: String,
    pub logo: String,
    pub cover: String,
    pub music: String,
    pub click: String,
    pub speed: u32,
    pub font: Font,
    pub background_ms: u32,
    pub background_fade: Fade,
    pub character_fade: Fade,
    pub highlight: [u8; 4],
    pub counters: Map<Counter>,
    pub nodes: Map<Node>,
    pub assets: Map<String>,
}
struct Reader<'a>(&'a [u8]);
pub(crate) fn decode(b: &[u8]) -> Result<String> {
    Ok(encoding_rs::SHIFT_JIS
        .decode_without_bom_handling_and_without_replacement(b)
        .context("invalid CP932 in Yuuki!Novel work file")?
        .into_owned())
}
impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let (v, tail) = self.0.split_at_checked(n).context("truncated WorkFile")?;
        self.0 = tail;
        Ok(v)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn number(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn count(&mut self, limit: usize) -> Result<usize> {
        let n = usize::try_from(self.number()?)?;
        ensure!(n <= limit, "WorkFile count {n} exceeds {limit}");
        Ok(n)
    }
    fn string(&mut self, max: usize) -> Result<String> {
        let n = self.count(max)?;
        decode(self.take(n)?)
    }
}
fn short(b: &[u8], p: usize, max: usize) -> Result<String> {
    let n = b[p] as usize;
    ensure!(n <= max, "invalid header string at {p}");
    decode(&b[p + 1..p + 1 + n])
}
pub(crate) fn asset(s: &str) -> Result<String> {
    if s.is_empty() {
        return Ok(String::new());
    }
    Ok(VfsPath::new(Mount::Asset, &s.replace('\\', "/"))?
        .relative()
        .to_ascii_lowercase())
}
// R.9.3 editor 4A1318 also imports Alpha 1 charts. They have no
// signature or version word. Zero is internal only, never accepted in .yne.
pub(crate) const ALPHA: u8 = 0;
const HEADER: usize = 2484;

// 44A8F0 initializes the fields before 44AD50 overlays a revision-specific
// prefix. Use file offsets here, not the aligned fields of the Delphi object.
fn defaults() -> [u8; HEADER] {
    let mut h = [0; HEADER];
    h[2354] = 30;
    h[2358] = 1;
    h[2366..2370].copy_from_slice(&500u32.to_le_bytes());
    h[2376] = 28;
    h[2384] = 1;
    h[2385..2388].fill(255);
    h[2393] = 255;
    h[2398..2400].fill(255);
    h[2401..2407].copy_from_slice(b"\x05BLIND");
    h[2434..2439].copy_from_slice(b"\x04NONE");
    h[2471..2475].copy_from_slice(&500u32.to_le_bytes());
    h
}

impl Book {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(recognizes(bytes), "invalid WorkFile signature");
        let n = u32::from_le_bytes(
            bytes
                .get(33..37)
                .context("truncated WorkFile version")?
                .try_into()?,
        );
        ensure!((1..=9).contains(&n), "unsupported WorkFile version {n}");
        Self::read(bytes, n as u8)
    }
    pub fn parse_alpha(bytes: &[u8]) -> Result<Self> {
        Self::read(bytes, ALPHA)
    }
    fn read(source: &[u8], version: u8) -> Result<Self> {
        ensure!(source.len() <= MAX_WORK as usize, "invalid WorkFile length");
        let mut r = Reader(source);
        let mut header = defaults();
        if version == ALPHA {
            r.take(8)?; // chart coordinates only
        } else {
            let length = match version {
                1 => 1586,
                2 | 3 => 2401,
                4 | 5 => 2481,
                6 => 2482,
                7 => 2483,
                8 | 9 => HEADER,
                _ => unreachable!(),
            };
            header[..length].copy_from_slice(r.take(length)?);
        }
        let bytes = &header[..];
        let word = |p: usize| u32::from_le_bytes(bytes[p..p + 4].try_into().unwrap());
        let mut first = short(bytes, 45, 255)?;
        let logo = asset(&short(bytes, 301, 255)?)?;
        let cover = asset(&short(bytes, 557, 255)?)?;
        let midi = short(bytes, 813, 255)?;
        let bgm = short(bytes, 1069, 255)?;
        let music = asset(if bgm.is_empty() { &midi } else { &bgm })?;
        let click = asset(&short(bytes, 2098, 255)?)?;
        let title = short(bytes, 1586, 255)?;
        let color = |p: usize| [bytes[p], bytes[p + 1], bytes[p + 2], 255];
        let font = Font {
            size: word(2376).clamp(1, 256),
            serif: word(2380) != 0,
            color: color(2385),
        };
        // R.9.3 480AFC / R.9.62 48A818 read the first effect for Graph*.
        // Char* passes the second effect and its own variant and time.
        // R.9.3 4A0FFE converts the old *menu order* via 480660.
        // This mapping applies to the project field only, never script arguments.
        let effect = if matches!(version, 2 | 3) {
            const ORDER: [u8; 10] = [0, 2, 3, 4, 5, 1, 6, 7, 8, 9];
            ORDER
                .get(word(2358) as usize)
                .context("invalid legacy transition index")?
                .to_string()
        } else {
            short(bytes, 2401, 32)?
        };
        let background_fade = Fade::new(&effect, word(2362), word(2366))?;
        ensure!(
            background_fade.kind != "DEFAULT",
            "recursive project transition"
        );
        let character_fade = Fade::new(&short(bytes, 2434, 32)?, word(2467), word(2471))?;
        // 4A0F38: no table through v2. 44A818 starts with the count;
        // 44A758 adds a table word and a per-counter shared byte in v5.
        if version >= 5 {
            r.take(4)?;
        }
        let count = if version >= 3 { r.count(4096)? } else { 0 };
        let mut counters = Map::new();
        for _ in 0..count {
            let name = r.string(1024)?;
            let c = Counter {
                initial: r.number()?,
                min: r.number()?,
                max: r.number()?,
                shared: version >= 5 && r.byte()? != 0,
            };
            ensure!(
                c.min <= c.initial && c.initial <= c.max,
                "invalid counter limits for {name}"
            );
            ensure!(counters.insert(name, c).is_none(), "duplicate counter");
        }
        // R.9.7 44C9F4 inserts a second table between counters and the chart.
        let mut windows = Map::new();
        if version == 9 {
            r.take(4)?;
            for _ in 0..r.count(4096)? {
                let key = r.string(1024)?;
                let file = asset(&r.string(4096)?)?;
                let vert = script::alignment(&r.string(64)?, ["TOP", "MIDDLE", "BOTTOM"])?;
                let horiz = script::alignment(&r.string(64)?, ["LEFT", "CENTER", "RIGHT"])?;
                let bounds = [r.number()?, r.number()?, r.number()?, r.number()?];
                // 44C974 scans the entire table and keeps the last exact match.
                windows.insert(
                    key,
                    Window {
                        file,
                        vert,
                        horiz,
                        bounds,
                    },
                );
            }
        }
        let mut nodes = Map::new();
        let mut total_ops = 0;
        let mut chart_start = None;
        for _ in 0..r.count(32768)? {
            let name = r.string(1024)?;
            if chart_start.is_none() {
                chart_start = Some(name.clone());
            }
            r.take(8)?; // editor chart X/Y
            let body = r.string(4 << 20)?;
            // The old editor imports node text unchanged (44A360), then
            // saves it as v7. Keep the source revision for diagnostics.
            let ops =
                script::compile(&body, version.max(7)).with_context(|| format!("node {name}"))?;
            total_ops += ops.len();
            ensure!(total_ops <= 262144, "WorkFile program limit");
            let mode = r.byte()?;
            ensure!(mode <= 2, "{name}: unknown link mode {mode}");
            let mut links = vec![];
            for _ in 0..8 {
                let on = r.byte()? != 0;
                let caption = r.string(4096)?;
                let target = r.string(1024)?;
                let gated = r.byte()? != 0;
                let key = r.string(1024)?;
                let threshold = r.number()?;
                if on && mode != 2 {
                    links.push(Link {
                        caption,
                        target,
                        condition: gated.then_some((key, threshold)),
                    });
                }
            }
            ensure!(
                nodes.insert(name, Node { ops, mode, links }).is_none(),
                "duplicate node"
            );
        }
        ensure!(r.0.is_empty(), "unexpected WorkFile trailer");
        // R.9.3 479600 falls back to ordinal zero, not lexical key order.
        if version <= 7 && !nodes.contains_key(&first) {
            first = chart_start.context("empty WorkFile chart")?;
        }
        ensure!(nodes.contains_key(&first), "unknown start node {first}");
        Ok(Self {
            revision: blake3::hash(source).to_hex().to_string(),
            version,
            first,
            title,
            logo,
            cover,
            music,
            click,
            speed: word(2354).min(10000),
            font,
            highlight: color(2397),
            background_ms: word(2366),
            background_fade,
            character_fade,
            numbering: if version >= 8 { bytes[2483] } else { 0 },
            windows,
            counters,
            nodes,
            assets: Map::new(),
        })
    }
    // Resolve just the paths the project names. Do not traverse unrelated game folders.
    pub fn resolve(&mut self, store: &dyn ClientStorage) -> Result<()> {
        let mut dirs = Map::<Map<String>>::new();
        let mut total = 0;
        let files = [&self.logo, &self.cover, &self.music, &self.click]
            .into_iter()
            .chain(self.windows.values().map(|w| &w.file))
            .chain(
                self.nodes
                    .values()
                    .flat_map(|n| n.ops.iter().filter_map(Op::file)),
            );
        let rules = [&self.background_fade, &self.character_fade]
            .into_iter()
            .filter_map(Fade::mask)
            .chain(
                self.nodes
                    .values()
                    .flat_map(|n| n.ops.iter().filter_map(Op::mask)),
            );
        for (file, rule) in rules
            .map(|m| (m, true))
            .chain(files.map(|f| (f.as_str(), false)))
        {
            if file.is_empty() || self.assets.contains_key(file) {
                continue;
            }
            let mut parent = String::new();
            let mut parts = file.split('/').peekable();
            while let Some(part) = parts.next() {
                if !dirs.contains_key(&parent) {
                    let entries = match store.list(Mount::Asset, &parent) {
                        Ok(names) => names,
                        Err(Error::NotFound) => vec![],
                        Err(e) => return Err(e.into()),
                    };
                    total += entries.len();
                    ensure!(
                        total <= 131072 && dirs.len() < 4096,
                        "asset directory budget exceeded"
                    );
                    dirs.insert(
                        parent.clone(),
                        entries
                            .into_iter()
                            .map(|s| (s.to_ascii_lowercase(), s))
                            .collect(),
                    );
                }
                let entries = &dirs[&parent];
                let actual = if rule && parts.peek().is_none() {
                    // Windows ChangeFileExt fallback occurs inside trans/.
                    rule_file(entries, part)
                } else {
                    entries.get(part).map_or(part, String::as_str)
                };
                if !parent.is_empty() {
                    parent.push('/')
                }
                parent.push_str(actual);
            }
            VfsPath::new(Mount::Asset, &parent)?;
            self.assets.insert(file.to_owned(), parent);
        }
        Ok(())
    }
    pub fn path<'a>(&'a self, file: &'a str) -> &'a str {
        self.assets.get(file).map_or(file, String::as_str)
    }
}

pub(crate) fn rule_file<'a>(entries: &'a Map<String>, part: &'a str) -> &'a str {
    if let Some(name) = entries.get(part) {
        return name;
    }
    let stem = part.rsplit_once('.').map_or(part, |(stem, _)| stem);
    entries
        .get(&format!("{stem}.png"))
        .or_else(|| entries.get(&format!("{stem}.bmp")))
        .map_or(part, String::as_str)
}

// Alpha 1 lacks a magic value. Check the first chart entry and minimum file
// extent before selecting this engine. Only the worker parses node scripts.
pub fn recognizes_alpha(source: &dyn crysirror_core::service::AssetReader) -> Result<bool> {
    use crysirror_resource::read_exact_at;
    const MIN_NODE: u64 = 4 + 8 + 4 + 1 + 8 * 18;
    let len = source.len()?;
    if !(12 + MIN_NODE..=MAX_WORK).contains(&len) {
        return Ok(false);
    }
    let mut head = [0; 16];
    read_exact_at(source, 0, &mut head)?;
    let count = u32::from_le_bytes(head[8..12].try_into()?);
    let name = u32::from_le_bytes(head[12..16].try_into()?);
    if !(1..=32768).contains(&count)
        || !(1..=1024).contains(&name)
        || 12 + MIN_NODE * u64::from(count) + u64::from(name) > len
    {
        return Ok(false);
    }
    let mut prefix = vec![0; name as usize + 12];
    read_exact_at(source, 16, &mut prefix)?;
    let mut r = Reader(&prefix);
    let key = r.take(name as usize)?;
    if key.contains(&0) || decode(key).is_err() {
        return Ok(false);
    }
    r.take(8)?;
    let body = r.number()?;
    if !(0..=4 << 20).contains(&body)
        || 12 + MIN_NODE * u64::from(count) + u64::from(name) + body as u64 > len
    {
        return Ok(false);
    }
    let mut mode = [0];
    read_exact_at(source, 16 + prefix.len() as u64 + body as u64, &mut mode)?;
    Ok(mode[0] <= 2)
}
