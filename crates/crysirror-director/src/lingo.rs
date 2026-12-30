// SPDX-License-Identifier: MPL-2.0
//! Bounded stack execution of Lscr handlers. No host source evaluation,
//! host commands, filesystem access or native Xtra dispatch.
use super::*;
mod display;
mod library;
mod order;
pub(crate) mod source;
use movie::{Movie, long, slice, word};
use order::{Items, Lists};
pub fn decode(bytes: &[u8]) -> String {
    encoding_rs::MACINTOSH.decode(bytes).0.into_owned()
}
pub fn names(b: &[u8]) -> Result<Vec<String>> {
    let mut pos = word(b, 16)? as usize;
    (0..word(b, 18)?)
        .map(|_| {
            let len = slice(b, pos, 1)?[0] as usize;
            pos += 1;
            let s = decode(slice(b, pos, len)?);
            pos += len;
            Ok(s)
        })
        .collect()
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Value {
    Int(i32),
    Text(String),
    Symbol(String),
    Reference(u16),
    File(u32),
    Xtra(String),
    Instance(u32),
    Field(u16),
    Member(u16),
    Channel(u16),
    Rect([i32; 4]),
    Point([i32; 2]),
    List(u32),
    Void,
}
use Value::*;
impl Value {
    fn int(&self) -> Result<i32> {
        match self {
            Int(n) => Ok(*n),
            Void => Ok(0),
            _ => bail!("integer required, got {self:?}"),
        }
    }
    fn text(&self, lists: &Lists) -> String {
        match self {
            Int(n) => n.to_string(),
            Text(s) | Symbol(s) => s.clone(),
            Void => "<Void>".into(),
            Reference(i) => format!("variable {i}"),
            File(i) => format!("FileIO {i}"),
            Xtra(s) => s.clone(),
            Instance(i) => format!("instance {i}"),
            Rect([x, y, r, b]) => format!("rect({x}, {y}, {r}, {b})"),
            Point([x, y]) => format!("point({x}, {y})"),
            Channel(i) => format!("sprite {i}"),
            Field(i) => format!("field {i}"),
            Member(i) => format!("member {i}"),
            List(id) => lists.format(*id),
        }
    }
    fn literal(&self, lists: &Lists) -> String {
        match self {
            Text(t) => format!("\"{t}\""),
            Symbol(s) => format!("#{s}"),
            _ => self.text(lists),
        }
    }
    fn truth(&self) -> bool {
        !matches!(self, Void | Int(0))
    }
}
struct Handler {
    loose: bool,
    name: String,
    range: std::ops::Range<usize>,
}
struct Script {
    link: Option<Arc<[u16]>>,
    version: u16,
    data: Vec<u8>,
    handlers: Vec<Handler>,
}
impl Script {
    fn constant(&self, index: usize) -> Result<Value> {
        let b = &self.data;
        let stride = if self.version < 0x4b1 { 6 } else { 8 };
        let index = if self.version >= 0x6a4 {
            index.checked_mul(stride).context("literal overflow")?
        } else {
            index
        };
        ensure!(
            index % stride == 0 && index / stride < word(b, 78)? as usize,
            "bad literal index {index}"
        );
        let p = long(b, 80)?.checked_add(index).context("literal index")?;
        let v = long(b, p + stride - 4)?;
        match if stride == 8 {
            long(b, p)?
        } else {
            word(b, p)? as usize
        } {
            1 => {
                let pos = long(b, 88)?.checked_add(v).context("literal offset")?;
                let len = long(b, pos)?;
                ensure!((1..=8192).contains(&len), "invalid literal size");
                let text = slice(b, pos + 4, len)?;
                ensure!(text.last() == Some(&0), "string terminator");
                Ok(Text(decode(&text[..len - 1])))
            }
            4 => Ok(Int(v as i32)),
            x => bail!("unsupported Director literal type {x}"),
        }
    }
}
#[derive(Default)]
pub struct Scripts {
    names: Vec<String>,
    symbols: Vec<String>,
    pub windows: bool,
    calendar: bool,
    members: BTreeMap<u16, Script>,
    movies: Vec<u16>,
}
impl Scripts {
    pub fn parse(
        names: Vec<String>,
        code: Vec<(Option<u16>, Vec<u8>)>,
        cast: &BTreeMap<u16, Vec<u8>>,
        version: u16,
    ) -> Result<Self> {
        let symbols = names;
        let names: Vec<_> = symbols.iter().map(|n| n.to_ascii_lowercase()).collect();
        let mut members = BTreeMap::new();
        let mut movies = Vec::new();
        let mut total = 0;
        for (mapped, b) in code {
            let id = mapped.unwrap_or(word(&b, 46)?);
            let mut handlers = Vec::new();
            let offset = long(&b, 74)?;
            let count = word(&b, 72)? as usize;
            total += count;
            ensure!(total <= 16384, "Lingo handler budget");
            for h in slice(&b, offset, count * if version >= 0x6a4 { 46 } else { 42 })?
                .chunks_exact(if version >= 0x6a4 { 46 } else { 42 })
            {
                let key = word(h, 0)?;
                let name = if key == 65535 {
                    "exitframe".to_string()
                } else {
                    names
                        .get(key as usize)
                        .context("handler name index")?
                        .clone()
                };
                let start = long(h, 8)?;
                let size = long(h, 4)?;
                slice(&b, start, size)?;
                handlers.push(Handler {
                    loose: key == 65535,
                    name,
                    range: start..start + size,
                });
            }
            if cast
                .get(&id)
                .is_some_and(|c| c[6] == 11 && c.get(8..10) == Some(&[0, 3]))
            {
                movies.push(id)
            }
            ensure!(
                members
                    .insert(
                        id,
                        Script {
                            link: None,
                            version,
                            data: b,
                            handlers
                        }
                    )
                    .is_none(),
                "duplicate script member {id}"
            );
        }
        Ok(Self {
            names,
            symbols,
            windows: false,
            calendar: members.values().any(|script| {
                script.handlers.iter().any(|h| {
                    script.data[h.range.clone()]
                        .windows(2)
                        .any(|v| v == [0x5c, 0])
                })
            }),
            members,
            movies,
        })
    }
    pub fn common_globals(&self, other: &Self) -> Vec<(u16, u16)> {
        let ids: BTreeMap<_, _> = self
            .names
            .iter()
            .enumerate()
            .map(|(i, key)| (key, i as u16))
            .collect();
        other
            .names
            .iter()
            .enumerate()
            .filter_map(|(i, k)| Some((*ids.get(k)?, i as u16)))
            .collect()
    }
    pub fn uses_calendar(&self) -> bool {
        self.calendar
    }
    pub fn has_handlers(&self) -> bool {
        !self.members.is_empty()
    }
    pub fn watches_mouse(&self, id: u16) -> bool {
        [
            "mousedown",
            "mouseup",
            "mouseupoutside",
            "mouseenter",
            "mouseleave",
            "mousewithin",
        ]
        .iter()
        .any(|e| self.find(id, e).is_some())
    }
    fn find(&self, id: u16, event: &str) -> Option<usize> {
        self.members
            .get(&id)?
            .handlers
            .iter()
            .rposition(|h| h.name == event)
    }
}

#[derive(Serialize, Deserialize, Default, Clone, Copy)]
pub struct Override {
    #[serde(default)]
    pub member: Option<u16>,
    #[serde(default)]
    pub constraint: u16,
    #[serde(default)]
    pub kind: Option<u8>,
    pub rect: Option<[i32; 4]>,
    pub hidden: bool,
    pub puppet: bool,
    #[serde(default)]
    pub released: bool,
    pub editable: Option<bool>,
}
// Save the bytecode call chain at an opcode boundary. The innermost
// activation comes first. A parent only consumes the result of a function
// call, never the result of a statement.
#[derive(Serialize, Deserialize, Default)]
struct Activation {
    id: u16,
    h: usize,
    args: Vec<Value>,
    pc: usize,
    stack: Vec<Value>,
    locals: BTreeMap<usize, Value>,
    calls: Vec<(usize, bool)>,
    wants_result: bool,
}
impl Activation {
    fn new(id: u16, h: usize, args: Vec<Value>) -> Self {
        Self {
            id,
            h,
            args,
            ..Self::default()
        }
    }
    fn valid(&self, m: &Movie, lists: &Lists) -> bool {
        self.stack.len() <= 128
            && self.args.len() <= 256
            && self.calls.len() <= 32
            && self.locals.keys().all(|i| *i < 256)
            && self
                .args
                .iter()
                .chain(&self.stack)
                .chain(self.locals.values())
                .all(|v| !matches!(v,List(id) if lists.get(*id).is_err()))
            && m.lingo
                .members
                .get(&self.id)
                .and_then(|s| s.handlers.get(self.h))
                .is_some_and(|h| self.pc < h.range.len())
    }
}
#[derive(Serialize, Deserialize, Default)]
pub struct State {
    #[serde(default)]
    hit: BTreeMap<u16, display::Hit>,
    #[serde(default)]
    pub layouts: BTreeMap<u16, display::Layout>,
    #[serde(default)]
    pub selection: Option<(u16, usize, usize)>,
    #[serde(default)]
    pending: Vec<Activation>,
    #[serde(default)]
    pub starting: bool,
    #[serde(default)]
    suspended_score: bool,
    #[serde(skip)]
    entering: bool,
    #[serde(default)]
    lists: Lists,
    #[serde(default)]
    pub overrides: BTreeMap<u16, Override>,
    #[serde(default)]
    pub puppet_tempo: Option<u8>,
    #[serde(default)]
    pub fields: BTreeMap<u16, String>,
    #[serde(default)]
    pub links: BTreeMap<u16, String>,
    #[serde(default)]
    pub next_movie: Option<(String, usize)>,
    #[serde(default)]
    pub palette_copies: BTreeMap<u16, u16>,
    #[serde(skip)]
    pub save_movie: Option<BTreeMap<u16, u16>>,
    #[serde(default)]
    dynamic_fields: BTreeMap<u16, (String, String)>,
    #[serde(skip)]
    pub changed: bool,
    pub frame: usize,
    pub files: OutputFiles,
    pub next: Option<usize>,
    pub globals: BTreeMap<u16, Value>,
    pub paused: bool,
    pub stopped: bool,
    pub click: u16,
    pub down: bool,
    pub mouse: [i32; 2],
    pub started: bool,
    pub elapsed: u64,
    pub tempo: u8,
    #[serde(default)]
    pub frame_rate: u16,
    #[serde(default)]
    delimiter: Option<char>,
    #[serde(skip)]
    pub civil: Option<crysirror_core::service::CivilTime>,
    #[serde(skip)]
    pub capture: Option<String>,
    #[serde(default)]
    test_lib: bool,
    #[serde(default)]
    pub child: Option<Box<nested::Clip>>,
    #[serde(default)]
    pub media: media::Positions,
    pub ticks: u64,
    #[serde(default)]
    pub last_click: u64,
    pub timer: u64,
    pub events: u64,
    #[serde(default)]
    pub returns: Vec<usize>,
    #[serde(skip)]
    pub stop_event: bool,
    #[serde(skip)]
    from_score: bool,
    #[serde(skip)]
    jump_serial: u64,
    pub output: std::collections::VecDeque<String>,
}
impl State {
    pub fn valid(&self, m: &Movie) -> bool {
        self.media.valid(m)
            && self.child.as_ref().is_none_or(|c| c.valid())
            && self.links.len() <= 256
            && self
                .links
                .iter()
                .all(|(&id, name)| m.is_link(id) && host::valid_leaf(name))
            && self
                .next_movie
                .as_ref()
                .is_none_or(|(name, n)| host::valid_leaf(name) && *n <= 65535)
            && self.palette_copies.len() <= 64
            && self
                .palette_copies
                .iter()
                .all(|(dst, src)| m.can_copy_palette(*src, *dst))
            && self.pending.len() <= 16
            && self.layouts.iter().all(|(id, l)| {
                m.fields.contains_key(id)
                    && l.style.len() <= 65536
                    && l.size != Some(0)
                    && l.rect
                        .is_none_or(|r| r.iter().all(|v| (-65536..=65536).contains(v)))
            })
            && self
                .selection
                .is_none_or(|(id, a, b)| m.fields.contains_key(&id) && a <= 65536 && b <= 65536)
            && self.hit.len() <= 1024
            && self.hit.values().all(display::Hit::valid)
            && self.overrides.iter().all(|(ch, v)| {
                (1..=1024).contains(ch)
                    && v.member.is_none_or(|id| {
                        id == 0
                            || m.fields.contains_key(&id)
                            || m.bitmaps.contains_key(&id)
                            || m.is_link(id)
                    })
            })
            && self.pending.iter().all(|a| a.valid(m, &self.lists))
            && self.lists.valid()
            && self
                .globals
                .values()
                .all(|v| !matches!(v,List(id) if !self.lists.0.contains_key(id)))
            && self.dynamic_fields.len() <= 64
            && self.dynamic_fields.iter().all(|(k, (name, text))| {
                *k > 0 && !m.cast.contains_key(k) && name.len() <= 128 && text.len() <= 65536
            })
            && self.overrides.len() <= 1024
            && self.overrides.values().all(|c| {
                c.rect
                    .is_none_or(|r| r.iter().all(|x| (-65536..=65536).contains(x)))
            })
            && self
                .fields
                .iter()
                .all(|(id, text)| m.fields.contains_key(id) && text.len() <= 65536)
            && self.returns.len() <= 64
            && self.returns.iter().all(|&f| f < m.frames.len())
            && self.files.valid()
            && self.frame < m.frames.len()
            && self.next.is_none_or(|n| n < m.frames.len())
            && self.globals.len() <= 256
            && self.output.len() <= 64
            && self.frame_rate <= m.config.fps.max(120)
    }
    pub fn rect(&self, s: &movie::Sprite) -> Option<[i32; 4]> {
        let v = self.overrides.get(&s.channel).copied().unwrap_or_default();
        let r = v.rect.unwrap_or(s.rect);
        (!v.hidden && r[2] > 0 && r[3] > 0).then_some(r)
    }
    fn sprite_property(
        &mut self,
        m: &Movie,
        ch: u16,
        prop: i32,
        value: Option<Value>,
    ) -> Result<Value> {
        ensure!((1..=1024).contains(&ch), "bad sprite channel");
        let sprite = m.frames[self.frame]
            .sprites
            .iter()
            .find(|s| s.channel == ch);
        let mut over = self.overrides.get(&ch).copied().unwrap_or_default();
        let mut rect = over
            .rect
            .or_else(|| sprite.map(|s| s.rect))
            .unwrap_or_default();
        let [x, y, w, h] = rect;
        let mut reg = [0, 0];
        let current = over
            .member
            .or_else(|| sprite.map(|s| s.member))
            .unwrap_or_default();
        if m.bitmaps.contains_key(&current)
            && (over.member.is_some() || sprite.is_some_and(|s| s.kind == 1))
        {
            let (bw, bh, _, point) =
                movie::bitmap_size(m.cast.get(&current).context("missing bitmap")?)?;
            reg = [
                (i64::from(point[0]) * i64::from(w) / i64::from(bw)) as i32,
                (i64::from(point[1]) * i64::from(h) / i64::from(bh)) as i32,
            ];
        }
        if m.is_link(current) || m.ole_bitmaps.contains_key(&current) {
            reg = [w / 2, h / 2];
        }
        if let Some(value) = value {
            let v = match (&value, prop) {
                (Field(id), 37) => i32::from(*id),
                (Rect(_), 34) | (Point(_), 33) => 0,
                _ => value.int()?,
            };
            ensure!(
                (-32768..=32767).contains(&v),
                "sprite value outside signed word range"
            );
            match prop {
                1 => {
                    ensure!(
                        matches!(v, 0 | 1 | 7 | 16),
                        "unsupported dynamic sprite type {v}"
                    );
                    over.kind = Some(v as u8)
                }
                4 | 35 | 37 => {
                    let id = u16::try_from(v)?;
                    let [a, b] = [x + reg[0], y + reg[1]];
                    rect = if id == 0 {
                        [a, b, 0, 0]
                    } else if m.is_link(id) {
                        let cast = &m.cast[&id];
                        let w = i32::from(word(cast, 14)?) - i32::from(word(cast, 10)?);
                        let h = i32::from(word(cast, 12)?) - i32::from(word(cast, 8)?);
                        ensure!(
                            (1..=4096).contains(&w) && (1..=4096).contains(&h),
                            "invalid movie bounds"
                        );
                        [a - w / 2, b - h / 2, w, h]
                    } else if m.bitmaps.contains_key(&id) {
                        let (w, h, _, p) = movie::bitmap_size(&m.cast[&id])?;
                        [a - p[0], b - p[1], w as i32, h as i32]
                    } else {
                        ensure!(
                            m.fields.contains_key(&id),
                            "unsupported dynamic sprite member {id}"
                        );
                        let [_, _, w, h] = self.field_bounds(m, id)?;
                        [a, b, w, h]
                    };
                    over.member = Some(id);
                }
                5 => {
                    ensure!((0..=1024).contains(&v), "constraint channel");
                    over.constraint = v as u16;
                }
                33 => {
                    let Point([a, b]) = value else {
                        bail!("point required")
                    };
                    rect[0] = self.constrain(over.constraint, 0, a) - reg[0];
                    rect[1] = self.constrain(over.constraint, 1, b) - reg[1];
                }
                34 => {
                    let Rect([a, b, c, d]) = value else {
                        bail!("rect required")
                    };
                    rect = display::checked_rect(a, b, c, d)?;
                }
                8 => rect[3] = v,
                11 => rect[0] = v,
                13 | 14 => {
                    let axis = (prop - 13) as usize;
                    rect[axis] = v - reg[axis];
                    for k in 0..2 {
                        if k == axis || m.config.version < 0x500 {
                            rect[k] = self.constrain(over.constraint, k, rect[k] + reg[k]) - reg[k];
                        }
                    }
                }
                18 => {
                    over.released = over.puppet && !value.truth();
                    over.puppet = value.truth()
                }
                19 => rect[0] = v - w,
                23 => rect[1] = v,
                25 => over.hidden = !value.truth(),
                27 => rect[2] = v,
                31 => over.editable = Some(value.truth()),
                _ => bail!("unsupported sprite setter {prop}"),
            }
            if rect != [x, y, w, h] || prop == 34 {
                ensure!(
                    rect.iter().all(|x| (-65536..=65536).contains(x)),
                    "sprite geometry limit"
                );
                over.rect = Some(rect)
            }
            self.overrides.insert(ch, over);
            self.changed = true;
            return Ok(Void);
        }
        let member = over
            .member
            .unwrap_or_else(|| sprite.map_or(0, |s| s.member));
        if prop == 33 {
            return Ok(Point([x + reg[0], y + reg[1]]));
        }
        if prop == 34 {
            return Ok(Rect([x, y, x + w, y + h]));
        }
        if prop == 37 && m.fields.contains_key(&member) {
            return Ok(Field(member));
        }
        Ok(Int(match prop {
            1 => over
                .kind
                .map_or_else(|| sprite.map_or(0, |s| s.kind as i32), i32::from),
            2 => sprite.map_or(0, |s| s.back as i32),
            3 => y + h,
            4 | 35 => member.into(),
            5 => over.constraint.into(),
            7 => sprite.map_or(0, |s| s.fore as i32),
            8 => h,
            10 => sprite.map_or(0, |s| s.ink as i32),
            11 => x,
            12 => sprite.map_or(0, |s| s.pen as i32),
            13 => x + reg[0],
            14 => y + reg[1],
            18 => over.puppet as i32,
            19 => x + w,
            23 => y,
            25 => (!over.hidden) as i32,
            27 => w,
            29 => sprite.map_or(0, |s| s.script as i32),
            31 => over
                .editable
                .unwrap_or_else(|| sprite.is_some_and(|s| s.editable)) as i32,
            _ => bail!("unsupported sprite getter {prop}"),
        }))
    }
    fn field_property(
        &mut self,
        m: &Movie,
        key: u16,
        prop: i32,
        value: Option<Value>,
    ) -> Result<Value> {
        let original = m.fields.get(&key).context("unknown text member")?;
        match (prop, value) {
            (2, Some(v)) => {
                let text = v.text(&self.lists);
                ensure!(text.len() <= 65536, "field size");
                self.fields.insert(key, text);
                if let Some(l) = self.layouts.get_mut(&key) {
                    l.style.clear()
                }
                if self.selection.is_some_and(|(id, _, _)| id == key) {
                    self.selection = None
                }
                self.changed = true;
                Ok(Void)
            }
            (2, None) => Ok(Text(
                self.fields.get(&key).unwrap_or(&original.text).clone(),
            )),
            (3, v) => self.style(m, key, [0; 8], v),
            (4, Some(Text(font))) => {
                ensure!(font.len() <= 256, "font name");
                self.layouts.entry(key).or_default().font = font;
                self.changed = true;
                Ok(Void)
            }
            (4, None) => Ok(Text(
                self.layouts
                    .get(&key)
                    .map(|l| l.font.clone())
                    .unwrap_or_default(),
            )),
            (7, Some(Int(size))) => {
                ensure!((1..=512).contains(&size), "text size");
                self.layouts.entry(key).or_default().size = Some(size as u16);
                self.changed = true;
                Ok(Void)
            }
            (7, None) => Ok(Int(self
                .layouts
                .get(&key)
                .and_then(|l| l.size)
                .unwrap_or(original.size)
                .into())),
            _ => bail!("unsupported field property {prop}"),
        }
    }
    fn marker(&self, m: &Movie, step: i32) -> u16 {
        let mut points: Vec<_> = m.labels.values().copied().collect();
        points.sort_unstable();
        points.dedup();
        let count = points.partition_point(|&f| f as usize <= self.frame + 1);
        if points.is_empty() || count == 0 && step == 0 {
            return 0;
        }
        let at = (count as i64 - 1 + i64::from(step)).clamp(0, points.len() as i64 - 1);
        points[at as usize]
    }
    fn target(&self, m: &Movie, value: &Value) -> Result<usize> {
        let frame = match value {
            Symbol(s) if s == "next" => self.marker(m, 1),
            Symbol(s) if s == "previous" => self.marker(m, -1),
            Symbol(s) if s == "loop" => self.marker(m, 0),
            Text(s) | Symbol(s) => *m
                .labels
                .get(&s.to_ascii_lowercase())
                .with_context(|| format!("unknown marker {s}"))?,
            _ => value.int()?.try_into()?,
        };
        ensure!(
            frame as usize <= m.frames.len(),
            "target frame {frame} outside Score"
        );
        Ok(usize::from(frame.saturating_sub(1)))
    }
    fn object(&mut self, scripts: &Scripts, receiver: u16, values: &[Value]) -> Result<Value> {
        let name = scripts
            .names
            .get(receiver as usize)
            .context("unknown receiver")?;
        if name == "objectp"
            && let [arg] = values
        {
            let value = if let Symbol(key) = arg {
                scripts
                    .names
                    .iter()
                    .position(|s| s.eq_ignore_ascii_case(key))
                    .and_then(|i| self.globals.get(&(i as u16)))
                    .unwrap_or(&Void)
            } else {
                arg
            };
            return Ok(Int(
                matches!(value,File(id) if self.files.open.contains_key(id)) as i32,
            ));
        }
        if self.test_lib
            && name == "unittest"
            && matches!(values,[Symbol(key)] if key.eq_ignore_ascii_case("mnew"))
        {
            return Ok(Xtra("unittest".into()));
        }
        if self.test_lib && matches!(self.globals.get(&receiver),Some(Xtra(k)) if k=="unittest") {
            return self.test_object(values);
        }
        if name == "fileio"
            && let [Symbol(method), Text(mode), Text(path)] = values
            && method.eq_ignore_ascii_case("mnew")
            && mode.eq_ignore_ascii_case("write")
        {
            return self.files.create(path);
        }
        if let Some(File(id)) = self.globals.get(&receiver) {
            return self.files.send(*id, values);
        }
        bail!("unsupported Director object call {name}")
    }
    pub(super) fn builtin(&mut self, m: &Movie, name: &str, args: &[Value]) -> Result<Value> {
        let v = match (name, args) {
            ("new", [Symbol(k)]) if k.eq_ignore_ascii_case("field") => {
                ensure!(self.dynamic_fields.len() < 64, "dynamic field limit");
                let id = (1..=u16::MAX)
                    .find(|i| !m.cast.contains_key(i) && !self.dynamic_fields.contains_key(i))
                    .context("no free cast slot")?;
                self.dynamic_fields.insert(id, Default::default());
                Field(id)
            }
            ("rect", [Int(x), Int(y), Int(r), Int(b)]) => Rect([*x, *y, *r, *b]),
            ("point", [Int(x), Int(y)]) => {
                ensure!(
                    [*x, *y].iter().all(|v| (-32768..=32767).contains(v)),
                    "point bounds"
                );
                Point([*x, *y])
            }
            ("sprite", [Int(i)]) => {
                ensure!((1..=1024).contains(i), "sprite number");
                Channel(*i as u16)
            }
            ("member" | "cast", [Text(key)]) => {
                let id = m.member_by_name(key);
                if let Some(id) = id.filter(|id| !m.fields.contains_key(id)) {
                    Member(id)
                } else {
                    self.named_field(m, key)?
                }
            }
            ("duplicate", [Member(src), Member(dst)]) => {
                let src = self.palette_copies.get(src).copied().unwrap_or(*src);
                ensure!(
                    m.can_copy_palette(src, *dst),
                    "unsupported cast duplication {src} -> {dst}"
                );
                ensure!(
                    self.palette_copies.len() < 64 || self.palette_copies.contains_key(dst),
                    "cast duplication budget"
                );
                self.palette_copies.insert(*dst, src);
                Void
            }
            ("savemovie", []) => {
                ensure!(
                    self.dynamic_fields.is_empty()
                        && self.fields.is_empty()
                        && self.layouts.is_empty(),
                    "saveMovie with modified text"
                );
                self.save_movie = Some(self.palette_copies.clone());
                Void
            }
            ("selection", []) => Text(self.selected(m)?),
            ("updatestage", []) => {
                self.update_stage(m);
                self.changed = true;
                Void
            }
            ("rollover", []) => Int(self.rollover(None)),
            ("rollover", [Int(ch)]) => Int(self.rollover(Some(u16::try_from(*ch)?))),
            ("constrainh" | "constrainv", [Int(ch), Int(v)]) => {
                Int(self.constrain(u16::try_from(*ch)?, usize::from(name == "constrainv"), *v))
            }
            ("member" | "cast", [Int(slot)]) => {
                let id = u16::try_from(*slot)?;
                if m.fields.contains_key(&id) || self.dynamic_fields.contains_key(&id) {
                    Field(id)
                } else {
                    ensure!(m.cast.contains_key(&id), "unknown member {id}");
                    Member(id)
                }
            }
            ("numtochar", [Int(i)]) => {
                Text(order::character(m.lingo.windows, u8::try_from(*i)?).to_string())
            }
            ("sort", [List(id)]) => {
                self.lists
                    .0
                    .get_mut(id)
                    .context("missing list")?
                    .sort(m.lingo.windows)?;
                Void
            }
            ("findposnear", [List(id), key]) => self.lists.get(*id)?.near(m.lingo.windows, key)?,
            ("count", [List(id)]) => Int(self.lists.get(*id)?.len() as i32),
            ("getat", [List(id), index]) => {
                let Items::Linear(items) = self.lists.get(*id)? else {
                    bail!("getAt on property list")
                };
                items
                    .get(
                        usize::try_from(index.int()?)?
                            .checked_sub(1)
                            .context("list index")?,
                    )
                    .context("list index")?
                    .clone()
            }
            ("puppetsprite", [ch, flag]) => {
                self.sprite_property(m, ch.int()?.try_into()?, 18, Some(flag.clone()))?
            }
            ("puppettempo", [v]) => {
                // Classic Score control is a byte, even when Lingo passes
                // a negative delay or an integer above 255.
                let t = v.int()? as u8;
                if m.config.version >= 0x4c2 {
                    ensure!(t <= 120, "unsupported puppet tempo cue {t}")
                }
                self.puppet_tempo = (t != 0).then_some(t);
                Void
            }
            ("stageleft" | "stagetop", []) => Int(0),
            ("stageright", []) => Int(m.config.size[0] as i32),
            ("stagebottom", []) => Int(m.config.size[1] as i32),
            ("marker", [v]) => Int(i32::from(self.marker(m, v.int()?))),
            ("moviename", []) => Text(m.name.clone()),
            ("pathname", []) => Text("Movie:".into()),
            ("frametempo", []) => Int(if self.frame_rate == 0 {
                m.config.fps
            } else {
                self.frame_rate
            }
            .into()),
            ("frame", []) => Int(self.frame as i32 + 1),
            // Director defines nothing as an explicit empty statement.
            ("nothing", []) => Void,
            ("pausestate", []) => Int(self.paused as i32),
            ("lastclick", []) => Int((self
                .ticks
                .saturating_sub(self.last_click)
                .saturating_mul(60)
                / 1000) as i32),
            ("clickon", []) => Int(self.click as i32),
            ("mouseh", []) => Int(self.mouse[0]),
            ("mousev", []) => Int(self.mouse[1]),
            ("mousedown", []) => Int(self.down as i32),
            ("mouseup", []) => Int(!self.down as i32),
            ("ticks", []) => Int((self.ticks.saturating_mul(60) / 1000) as i32),
            ("timer", []) => {
                Int(((self.ticks.saturating_sub(self.timer)).saturating_mul(60) / 1000) as i32)
            }
            ("starttimer", []) => {
                self.timer = self.ticks;
                Void
            }
            ("put", values) => {
                let msg = values
                    .iter()
                    .map(|v| v.text(&self.lists))
                    .collect::<Vec<_>>()
                    .join(" ");
                if self.output.len() >= 64 {
                    self.output.pop_front();
                }
                self.output.push_back(msg.chars().take(512).collect());
                Void
            }
            ("objectp", [v]) => {
                Int(matches!(v, File(_) | Xtra(_) | Instance(_) | Field(_) | Channel(_)) as i32)
            }
            ("openxlib", [Text(lib)]) if lib.eq_ignore_ascii_case("unittest") => {
                self.test_lib = true;
                Void
            }
            ("chars", [Text(s), a, b]) => {
                let a = a.int()?.max(1);
                let len = b.int()?.saturating_sub(a - 1).max(0);
                Text(
                    s.chars()
                        .skip((a - 1) as usize)
                        .take(len as usize)
                        .collect(),
                )
            }
            ("voidp", [v]) => Int(matches!(v, Void) as i32),
            ("integerp", [v]) => Int(matches!(v, Int(_)) as i32),
            ("stringp", [v]) => Int(matches!(v, Text(_)) as i32),
            ("symbolp", [v]) => Int(matches!(v, Symbol(_)) as i32),
            ("stopevent", []) => {
                self.stop_event = true;
                Void
            }
            ("xtra", [Text(k)]) if k.eq_ignore_ascii_case("fileio") => Xtra(k.clone()),
            ("new", [Xtra(k)]) if k.eq_ignore_ascii_case("fileio") => self.files.instance()?,
            ("createfile", [File(id), Text(path)]) => self.files.create_leaf(*id, path)?,
            ("openfile", [File(id), Text(path), Int(2)]) => self.files.open_leaf(*id, path)?,
            ("writestring", [File(id), Text(s)]) => self
                .files
                .send(*id, &[Symbol("mwritestring".into()), Text(s.clone())])?,
            ("closefile", [File(id)]) => self.files.send(*id, &[Symbol("mdispose".into())])?,
            ("play", [Symbol(tag)]) if tag.eq_ignore_ascii_case("done") => {
                self.play_done()?;
                Void
            }
            ("play", []) | ("playdone", []) => {
                self.play_done()?;
                Void
            }
            ("go", [Int(frame), Text(leaf)]) => {
                ensure!(
                    host::valid_leaf(leaf) && (1..=65535).contains(frame),
                    "invalid movie destination"
                );
                self.next_movie = Some((leaf.clone(), *frame as usize - 1));
                Void
            }
            ("go" | "play", [v]) => {
                if name == "play" {
                    ensure!(self.returns.len() < 64, "play stack limit");
                    self.returns
                        .push((self.frame + usize::from(self.from_score)) % m.frames.len())
                }
                self.jump_serial = self.jump_serial.wrapping_add(1);
                self.next = Some(self.target(m, v)?);
                self.paused = false;
                Void
            }
            ("pause", []) => {
                self.paused = true;
                Void
            }
            ("continue", []) => {
                self.paused = false;
                Void
            }
            ("halt" | "quit", []) => {
                self.stopped = true;
                Void
            }
            ("string", [v]) => Text(v.text(&self.lists)),
            ("length", [v]) => Int(v.text(&self.lists).chars().count() as i32),
            ("abs", [v]) => Int(v.int()?.wrapping_abs()),
            ("integer", [v]) => Int(v.text(&self.lists).parse()?),
            _ => bail!("unsupported Lingo call {name}/{}", args.len()),
        };
        Ok(v)
    }
    fn play_done(&mut self) -> Result<()> {
        self.next = Some(self.returns.pop().context("play done without play")?);
        self.jump_serial = self.jump_serial.wrapping_add(1);
        self.paused = false;
        Ok(())
    }
    fn send(
        &mut self,
        m: &Movie,
        channel: Option<u16>,
        args: &[Value],
        depth: usize,
        budget: &mut u32,
    ) -> Result<Value> {
        let [Symbol(event) | Text(event), params @ ..] = args else {
            bail!("sprite event name required")
        };
        let event = event.to_ascii_lowercase();
        let mut handled = false;
        let mut result = Void;
        let saved = std::mem::take(&mut self.stop_event);
        for sprite in &m.frames[self.frame].sprites {
            if channel.is_some_and(|n| n != sprite.channel) {
                continue;
            }
            let scripts = m
                .behaviors
                .get(&sprite.span)
                .map(Vec::as_slice)
                .unwrap_or_default();
            for &script in scripts {
                let Some(code) = m.lingo.members.get(&script) else {
                    continue;
                };
                let handler = m.lingo.find(script, &event).or_else(|| {
                    (event == "mouseup")
                        .then(|| {
                            code.handlers
                                .iter()
                                .position(|h| h.loose && h.range.len() > 1)
                        })
                        .flatten()
                });
                if let Some(h) = handler {
                    let mut values = vec![Instance(sprite.span)];
                    values.extend_from_slice(params);
                    self.events = self.events.saturating_add(1);
                    result = self.run(m, script, h, values, budget, depth + 1)?;
                    handled = true;
                    if self.stop_event {
                        self.stop_event = false;
                        break;
                    }
                }
            }
        }
        if !handled {
            for &script in &m.lingo.movies {
                if let Some(h) = m.lingo.find(script, &event) {
                    self.events = self.events.saturating_add(1);
                    result = self.run(m, script, h, params.to_vec(), budget, depth + 1)?;
                    break;
                }
            }
        }
        self.stop_event = saved;
        Ok(result)
    }
    pub fn behavior(
        &mut self,
        m: &Movie,
        id: u16,
        span: u32,
        event: &str,
        budget: &mut u32,
    ) -> Result<bool> {
        if let Some(h) = m.lingo.find(id, event) {
            self.events = self.events.saturating_add(1);
            self.from_score = span == m.frames[self.frame].span
                && matches!(event, "enterframe" | "exitframe" | "prepareframe");
            self.execute(
                m,
                Activation::new(id, h, vec![Instance(span)]),
                budget,
                0,
                self.entering && self.from_score,
            )
            .with_context(|| format!("frame {}, behavior {id} {event}", self.frame + 1))?;
            return Ok(true);
        }
        Ok(false)
    }
    pub fn frame_event(&mut self, m: &Movie, event: &str, budget: &mut u32) -> Result<()> {
        let frame = &m.frames[self.frame];
        if m.config.version < 0x4c2 {
            return self.dispatch(m, event, &[frame.action], budget);
        }
        self.stop_event = false;
        let mut handled = false;
        // A go from an exitFrame recursively enters the destination before
        // returning to the rest of the handlers on the original frame.
        for sprite in &frame.sprites {
            let scripts = m
                .behaviors
                .get(&sprite.span)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let member = if scripts.iter().any(|id| m.lingo.find(*id, event).is_some()) {
                None
            } else {
                Some(sprite.member)
            };
            for id in scripts.iter().copied().chain(member) {
                let serial = self.jump_serial;
                handled |= self.behavior(m, id, sprite.span, event, budget)?;
                if self.stop_event {
                    self.stop_event = false;
                    break;
                }
                if event == "exitframe" && self.jump_serial != serial {
                    let dest = self.next.context("no destination")?;
                    if dest != self.frame {
                        bail!("cross-frame jump within sprite event")
                    }
                    self.frame_event(m, "enterframe", budget)?;
                    break;
                }
            }
        }
        handled |= self.behavior(m, frame.action, frame.span, event, budget)?;
        if !handled {
            self.dispatch(m, event, &[], budget)?
        }
        Ok(())
    }
    pub fn dispatch(
        &mut self,
        m: &Movie,
        event: &str,
        targets: &[u16],
        budget: &mut u32,
    ) -> Result<()> {
        for &id in targets.iter().chain(&m.lingo.movies) {
            if id == 0 {
                continue;
            }
            if let Some(h) = m.lingo.find(id, event) {
                self.events = self.events.saturating_add(1);
                self.from_score = id == m.frames[self.frame].action
                    && matches!(event, "enterframe" | "exitframe" | "prepareframe");
                self.execute(
                    m,
                    Activation::new(id, h, vec![]),
                    budget,
                    0,
                    self.entering || event == "startmovie",
                )
                .with_context(|| format!("frame {}, member {id} {event}", self.frame + 1))?;
                break;
            }
        }
        Ok(())
    }
    pub fn pending(&self) -> bool {
        !self.pending.is_empty()
    }
    pub fn begin_frame(&mut self, m: &Movie, budget: &mut u32) -> Result<()> {
        self.entering = true;
        let result = self.frame_event(m, "enterframe", budget);
        self.entering = false;
        result
    }
    pub fn continue_frame(&mut self, m: &Movie, budget: &mut u32) -> Result<()> {
        if !self.pending() {
            self.lists.retain(self.globals.values());
            return Ok(());
        }
        self.from_score = self.suspended_score;
        let mut frames = std::mem::take(&mut self.pending).into_iter();
        let mut result = Void;
        while let Some(mut current) = frames.next() {
            if current.wants_result {
                current.stack.push(result);
            }
            result = self.execute(m, current, budget, frames.len(), true)?;
            if self.pending() {
                self.pending.extend(frames);
                break;
            }
        }
        Ok(())
    }
    fn run(
        &mut self,
        m: &Movie,
        id: u16,
        h: usize,
        args: Vec<Value>,
        budget: &mut u32,
        depth: usize,
    ) -> Result<Value> {
        self.execute(m, Activation::new(id, h, args), budget, depth, false)
    }
    fn execute(
        &mut self,
        m: &Movie,
        activation: Activation,
        budget: &mut u32,
        depth: usize,
        suspend: bool,
    ) -> Result<Value> {
        ensure!(depth < 16, "Lingo recursion limit");
        let Activation {
            id,
            h,
            mut args,
            mut pc,
            mut stack,
            mut locals,
            mut calls,
            ..
        } = activation;
        let script = &m.lingo.members[&id];
        let handler = script.handlers.get(h).context("local handler index")?;
        let b = &script.data[handler.range.clone()];
        let pop = |s: &mut Vec<Value>| s.pop().context("Lingo stack underflow");
        // A movie can spin on the 60 Hz clock. It only advances on host
        // ticks, so give control back after a bounded number of polls.
        let mut clock_reads = 0;
        while pc < b.len() {
            if suspend && (*budget == 0 || clock_reads >= 32) {
                self.suspended_score = self.from_score;
                self.pending.push(Activation {
                    id,
                    h,
                    args,
                    pc,
                    stack,
                    locals,
                    calls,
                    wants_result: false,
                });
                return Ok(Void);
            }
            ensure!(*budget > 0, "Lingo instruction budget at {pc:#x}");
            *budget -= 1;
            ensure!(
                stack.len() <= 128 && calls.len() <= 32,
                "operand stack limit"
            );
            let at = pc;
            let raw = b[pc];
            pc += 1;
            let n = match raw >> 6 {
                0 => 0,
                1 => 1,
                2 => 2,
                _ => 4,
            };
            let arg = match n {
                0 => 0,
                1 => slice(b, pc, 1)?[0] as usize,
                2 => word(b, pc)? as usize,
                _ => long(b, pc)?,
            };
            pc += n;
            let op = if n == 0 { raw } else { 0x40 | (raw & 63) };
            let slot = || -> Result<u16> {
                match &script.link {
                    None => Ok(u16::try_from(arg)?),
                    Some(remap) => remap.get(arg).copied().context("shared Lnam index"),
                }
            };
            let name = || {
                m.lingo
                    .names
                    .get(usize::from(slot()?))
                    .context("Lnam index")
            };
            let var = || -> Result<usize> {
                let stride = match script.version {
                    0..=0x4b0 => 6,
                    0x4b1..=0x6a3 => 8,
                    _ => 1,
                };
                ensure!(
                    arg % stride == 0 && arg / stride < 256,
                    "invalid local offset"
                );
                Ok(arg / stride)
            };
            match op {
                1 | 2 => return Ok(stack.pop().unwrap_or(Void)),
                3 => stack.push(Int(0)),
                4..=8 | 10..=19 | 21 | 22 => {
                    let rhs = pop(&mut stack)?;
                    let lhs = pop(&mut stack)?;
                    stack.push(binary(op, lhs, rhs, m.lingo.windows, &self.lists)?)
                }
                9 | 20 => {
                    let v = pop(&mut stack)?;
                    stack.push(Int(if op == 9 {
                        v.int()?.wrapping_neg()
                    } else {
                        (!v.truth()) as i32
                    }))
                }
                0x17 => {
                    let text = pop(&mut stack)?.text(&self.lists);
                    let mut ranges = [0; 8];
                    for i in ranges.iter_mut().rev() {
                        *i = pop(&mut stack)?.int()?
                    }
                    stack.push(Text(
                        text[chunk_with(&text, ranges, self.delimiter.unwrap_or(','))?].to_owned(),
                    ));
                }
                0x1e | 0x1f => {
                    let (count, _) = calls.pop().context("missing list length")?;
                    ensure!(count <= stack.len(), "list underflow");
                    let mut items = stack.split_off(stack.len() - count);
                    let list = if op == 0x1e {
                        Items::Linear(items)
                    } else {
                        ensure!(count % 2 == 0, "unpaired property list");
                        let mut props = Vec::with_capacity(count / 2);
                        let mut iter = items.drain(..);
                        while let Some(key) = iter.next() {
                            props.push((key, iter.next().context("property value")?));
                        }
                        Items::Keyed(props)
                    };
                    stack.push(self.lists.insert(list)?)
                }
                0x61 | 0x62 => {
                    let value = if op == 0x62 {
                        Some(pop(&mut stack)?)
                    } else {
                        None
                    };
                    let object = pop(&mut stack)?;
                    if let Member(id) = object
                        && name()? == "filename"
                        && m.cast.get(&id).is_some_and(|b| b[6] == 9)
                    {
                        if let Some(v) = value {
                            let Text(leaf) = v else {
                                bail!("expected movie filename")
                            };
                            ensure!(
                                host::valid_leaf(&leaf)
                                    && (self.links.contains_key(&id) || self.links.len() < 256),
                                "invalid linked movie name"
                            );
                            self.links.insert(id, leaf);
                            self.changed = true;
                            continue;
                        }
                        if let Some(path) = self.links.get(&id) {
                            stack.push(Text(path.clone()));
                            continue;
                        }
                        let b = &m.cast[&id];
                        let info = slice(b, 6 + usize::from(word(b, 0)?), long(b, 2)?)?;
                        stack.push(Text(media::string(info, 3)?));
                        continue;
                    }
                    if let Channel(ch) = object {
                        let prop = match name()?.as_str() {
                            "visible" => 25,
                            "member" => 37,
                            "membernum" => 35,
                            "rect" => 34,
                            "loc" => 33,
                            "loch" => 13,
                            "locv" => 14,
                            "editable" => 31,
                            "constraint" => 5,
                            key => bail!("unsupported sprite property {key}"),
                        };
                        let v = self.sprite_property(m, ch, prop, value)?;
                        if op == 0x61 {
                            stack.push(v)
                        }
                        continue;
                    }
                    let Field(id) = object else {
                        bail!("unsupported object property {}", name()?)
                    };
                    let key = name()?.as_str();
                    if let Some((field_name, text)) = self.dynamic_fields.get_mut(&id) {
                        let target = match key {
                            "name" => field_name,
                            "text" => text,
                            _ => bail!("unsupported field property {key}"),
                        };
                        if let Some(v) = value {
                            let new = v.text(&self.lists);
                            ensure!(
                                new.len() <= if key == "name" { 128 } else { 65536 },
                                "field property length"
                            );
                            *target = new
                        } else {
                            stack.push(Text(target.clone()))
                        }
                    } else if !matches!(key, "text" | "textsize" | "textstyle" | "textfont") {
                        let v = self.field_meta(m, id, key, value)?;
                        if op == 0x61 {
                            stack.push(v)
                        }
                    } else {
                        let code = match key {
                            "textstyle" => 3,
                            "textfont" => 4,
                            "text" => 2,
                            "textsize" => 7,
                            _ => bail!("unsupported authored field property {key}"),
                        };
                        let v = self.field_property(m, id, code, value)?;
                        if op == 0x61 {
                            stack.push(v)
                        }
                    }
                }
                0x21 => {
                    let l = stack.len();
                    ensure!(l >= 2, "swap underflow");
                    stack.swap(l - 1, l - 2);
                }
                0x41 | 0x6e | 0x6f if matches!(raw, 0x41 | 0x81 | 0xc1 | 0xae | 0xef) => stack
                    .push(Int(match n {
                        1 => arg as i8 as i32,
                        2 => arg as i16 as i32,
                        _ => arg as i32,
                    })),
                0x42 | 0x43 => calls.push((arg, op == 0x43)),
                0x44 => stack.push(script.constant(arg)?),
                0x45 => stack.push(Symbol(
                    m.lingo
                        .symbols
                        .get(usize::from(slot()?))
                        .context("symbol name")?
                        .clone(),
                )),
                0x46 => {
                    name()?;
                    stack.push(Reference(slot()?));
                }
                0x60 if name()? == "itemdelimiter" => {
                    let Text(d) = pop(&mut stack)? else {
                        bail!("itemDelimiter expects text")
                    };
                    self.delimiter = Some(d.chars().next().context("empty itemDelimiter")?);
                }
                0x5f if name()? == "itemdelimiter" => {
                    stack.push(Text(self.delimiter.unwrap_or(',').to_string()))
                }
                0x5c if arg == 0 => {
                    let prop = pop(&mut stack)?.int()?;
                    stack.push(self.calendar(prop)?);
                }
                0x5f if name()? == "moviename" => stack.push(self.builtin(m, "moviename", &[])?),
                0x5f if name()? == "currentspritenum" => {
                    let span = args.first().and_then(|v| {
                        if let Instance(span) = v {
                            Some(*span)
                        } else {
                            None
                        }
                    });
                    let channel = m.frames[self.frame]
                        .sprites
                        .iter()
                        .find(|s| Some(s.span) == span)
                        .map_or(0, |s| s.channel);
                    stack.push(Int(channel as i32))
                }
                0x18 => {
                    if script.version >= 0x4b1 {
                        ensure!(matches!(pop(&mut stack)?.int()?, 0 | 1), "external cast")
                    }
                    let id = u16::try_from(pop(&mut stack)?.int()?)?;
                    let mut parts = [0; 8];
                    for v in parts.iter_mut().rev() {
                        *v = pop(&mut stack)?.int()?
                    }
                    self.select(m, id, parts)?;
                }
                0x5c | 0x5d if arg == 7 && matches!(stack.last(), Some(Int(0x17 | 0x18))) => {
                    let start = pop(&mut stack)?.int()? == 0x18;
                    let (id, mut a, mut b) = self.selection.unwrap_or_default();
                    if op == 0x5d {
                        let n = pop(&mut stack)?.int()?.max(0) as usize;
                        let end = self.text(m, id)?.chars().count();
                        if start {
                            a = n.min(end)
                        } else {
                            b = n.min(end)
                        }
                        self.selection = Some((id, a, b));
                        self.changed = true;
                    } else {
                        stack.push(Int(if start { a } else { b } as i32))
                    }
                }
                0x5c if arg == 7 => {
                    let prop = pop(&mut stack)?.int()?;
                    let name = match prop {
                        0x0e => "lastclick",
                        0x15 => "pausestate",
                        0x22 => "timer",
                        _ => bail!("unsupported system property {prop}"),
                    };
                    if name != "pausestate" {
                        clock_reads += 1
                    }
                    stack.push(self.builtin(m, name, &[])?)
                }
                0x5c | 0x5d if matches!(arg, 6 | 9 | 11 | 12) => {
                    let prop = pop(&mut stack)?.int()?;
                    let value = if op == 0x5d {
                        Some(pop(&mut stack)?)
                    } else {
                        None
                    };
                    if arg != 6 && script.version >= 0x4b1 {
                        ensure!(
                            matches!(pop(&mut stack)?.int()?, 0 | 1),
                            "external cast library"
                        )
                    }
                    let target = pop(&mut stack)?;
                    if arg == 9 && prop == 10 && value.is_none() {
                        let key = match target {
                            Text(name) => m.member_by_name(&name).context("unknown cast name")?,
                            Member(id) | Field(id) => id,
                            v => u16::try_from(v.int()?)?,
                        };
                        ensure!(m.cast.contains_key(&key), "unknown cast slot");
                        stack.push(Int(key.into()));
                        continue;
                    }
                    let key = u16::try_from(target.int()?)?;
                    let v = if arg == 12 {
                        ensure!(prop == 3, "unsupported chunk property {prop}");
                        let mut parts = [0; 8];
                        for v in parts.iter_mut().rev() {
                            *v = pop(&mut stack)?.int()?
                        }
                        self.style(m, key, parts, value)?
                    } else if arg == 6 {
                        self.sprite_property(m, key, prop, value)?
                    } else {
                        self.field_property(m, key, prop, value)?
                    };
                    if op == 0x5c {
                        stack.push(v)
                    }
                }
                0x59..=0x5b => {
                    let mode = if op == 0x5b { 1 } else { arg >> 4 };
                    let target = pop(&mut stack)?;
                    let target = if arg & 15 == 6 && script.version >= 0x4b1 {
                        ensure!(matches!(target.int()?, 0 | 1), "external cast library");
                        pop(&mut stack)?
                    } else {
                        target
                    };
                    let mut ranges = [0i32; 8];
                    if op != 0x59 {
                        for i in ranges.iter_mut().rev() {
                            *i = pop(&mut stack)?.int()?;
                        }
                    }
                    let value = if op == 0x5b {
                        Text(String::new())
                    } else {
                        pop(&mut stack)?
                    };
                    let delimiter = self.delimiter.unwrap_or(',');
                    let append = |lists: &Lists, prior: &Value| -> Result<Value> {
                        if op == 0x59 && mode == 1 {
                            return Ok(value.clone());
                        }
                        let old = if matches!(prior, Void) {
                            String::new()
                        } else {
                            prior.text(lists)
                        };
                        let add = value.text(lists);
                        ensure!(old.len() + add.len() <= 65536, "Lingo string budget");
                        let mut range = if op == 0x59 {
                            0..old.len()
                        } else {
                            chunk_with(&old, ranges, delimiter)?
                        };
                        match mode {
                            1 => {}
                            2 => range.start = range.end,
                            3 => range.end = range.start,
                            _ => bail!("invalid assignment mode"),
                        }
                        let mut updated = old;
                        updated.replace_range(range, &add);
                        Ok(Text(updated))
                    };
                    match (arg & 15, target) {
                        (1 | 2, Reference(k)) => {
                            let v = append(&self.lists, self.globals.get(&k).unwrap_or(&Void))?;
                            self.globals.insert(k, v);
                            ensure!(self.globals.len() <= 256, "global variable budget");
                        }
                        (6, Text(name)) => {
                            let Field(k) = self.named_field(m, &name)? else {
                                bail!("expected field")
                            };
                            let prior = self.field_property(m, k, 2, None)?;
                            self.field_property(m, k, 2, Some(append(&self.lists, &prior)?))?;
                        }
                        (6, Int(field)) => {
                            let k = u16::try_from(field)?;
                            let prior = self.field_property(m, k, 2, None)?;
                            self.field_property(m, k, 2, Some(append(&self.lists, &prior)?))?;
                        }
                        (kind @ (4 | 5), Int(index)) => {
                            let scaled = op == 0x5b || (op == 0x5a && mode == 1);
                            let stride = if script.version < 0x4b1 {
                                6
                            } else if script.version < if scaled { 0x6a4 } else { 0x4c8 } {
                                8
                            } else {
                                1
                            };
                            ensure!(
                                index >= 0 && index % stride == 0 && index / stride < 256,
                                "bad variable slot"
                            );
                            let i = (index / stride) as usize;
                            if kind == 4 {
                                if i >= args.len() {
                                    args.resize(i + 1, Void)
                                }
                                args[i] = append(&self.lists, &args[i])?
                            } else {
                                let v = append(&self.lists, locals.get(&i).unwrap_or(&Void))?;
                                locals.insert(i, v);
                            }
                        }
                        _ => bail!("unsupported assignment target {arg:#x}"),
                    }
                }
                0x58 => {
                    let receiver = pop(&mut stack)?;
                    let (count, ret) = calls.pop().context("missing object arguments")?;
                    ensure!(count <= stack.len(), "object argument underflow");
                    let values = stack.split_off(stack.len() - count);
                    let result = match (arg, receiver) {
                        (1 | 2, Reference(slot)) => self.object(&m.lingo, slot, &values)?,
                        (kind @ (4 | 5), Int(offset)) => {
                            let stride = match script.version {
                                0..=0x4b0 => 6,
                                0x4b1..=0x4c7 => 8,
                                _ => 1,
                            };
                            ensure!(
                                offset >= 0 && offset % stride == 0,
                                "invalid object receiver"
                            );
                            let slot = (offset / stride) as usize;
                            let Some(File(file)) = (if kind == 4 {
                                args.get(slot)
                            } else {
                                locals.get(&slot)
                            }) else {
                                bail!("unsupported receiver object")
                            };
                            self.files.send(*file, &values)?
                        }
                        _ => bail!("unsupported object receiver kind {arg}"),
                    };
                    if ret {
                        stack.push(result)
                    }
                }
                0x48 | 0x49 => {
                    name()?;
                    stack.push(self.globals.get(&slot()?).cloned().unwrap_or(Void))
                }
                0x4b => stack.push(args.get(var()?).cloned().unwrap_or(Void)),
                0x4c => stack.push(locals.get(&var()?).cloned().unwrap_or(Void)),
                0x4e | 0x4f => {
                    name()?;
                    self.globals.insert(slot()?, pop(&mut stack)?);
                    ensure!(self.globals.len() <= 256, "global variable budget")
                }
                0x51 => {
                    let slot = var()?;
                    if args.len() <= slot {
                        args.resize(slot + 1, Void)
                    }
                    args[slot] = pop(&mut stack)?
                }
                0x52 => {
                    locals.insert(var()?, pop(&mut stack)?);
                }
                0x53..=0x55 => {
                    if op != 0x55 || !pop(&mut stack)?.truth() {
                        pc = if op == 0x54 {
                            at.checked_sub(arg)
                        } else {
                            at.checked_add(arg)
                        }
                        .context("branch overflow")?;
                        ensure!(pc < b.len(), "branch outside handler");
                    }
                }
                0x56 | 0x57 | 0x66 => {
                    let (count, ret) = calls.pop().context("Lingo missing argument count")?;
                    ensure!(count <= stack.len(), "Lingo argument underflow");
                    let values = stack.split_off(stack.len() - count);
                    if op != 0x56 && matches!(name()?.as_str(), "sendsprite" | "sendallsprites") {
                        let (channel, params) = if name()? == "sendsprite" {
                            let (number, params) =
                                values.split_first().context("sendSprite channel")?;
                            (Some(u16::try_from(number.int()?)?), params)
                        } else {
                            (None, values.as_slice())
                        };
                        let result = self.send(m, channel, params, depth, budget)?;
                        if ret {
                            stack.push(result)
                        }
                        continue;
                    }
                    if op != 0x56 && name()? == "do" {
                        let [Text(source)] = values.as_slice() else {
                            bail!("do requires a string")
                        };
                        let text = source.trim().to_ascii_lowercase();
                        if text.contains(['\r', '\n'])
                            || ["global ", "set ", "put ", "delete "]
                                .iter()
                                .any(|p| text.starts_with(p))
                        {
                            source::execute(self, m, budget, source)?;
                            if ret {
                                stack.push(Void)
                            }
                            continue;
                        }
                        let (cmd, expression) =
                            text.split_once(char::is_whitespace).unwrap_or((&text, ""));
                        let mut params = Vec::new();
                        if !expression.is_empty() {
                            let func = expression
                                .trim()
                                .strip_suffix("()")
                                .context("unsupported dynamic Lingo expression")?;
                            let (owner, index) = m
                                .lingo
                                .movies
                                .iter()
                                .find_map(|&i| m.lingo.find(i, func).map(|j| (i, j)))
                                .context("unknown movie function")?;
                            params.push(self.run(m, owner, index, vec![], budget, depth + 1)?)
                        }
                        let (owner, index) = m
                            .lingo
                            .movies
                            .iter()
                            .find_map(|&i| m.lingo.find(i, cmd).map(|j| (i, j)))
                            .context("unsupported dynamic Lingo command")?;
                        let result = self.run(m, owner, index, params, budget, depth + 1)?;
                        if ret {
                            stack.push(result)
                        }
                        continue;
                    }
                    if op != 0x56 && name()? == "return" {
                        ensure!(values.len() <= 1, "return arity");
                        return Ok(values.into_iter().next().unwrap_or(Void));
                    }
                    let target = if op == 0x56 {
                        Some((id, arg))
                    } else {
                        let label = name()?;
                        std::iter::once(&id)
                            .chain(&m.lingo.movies)
                            .find_map(|&owner| m.lingo.find(owner, label).map(|i| (owner, i)))
                    };
                    let result = if let Some((owner, i)) = target {
                        let r = self.execute(
                            m,
                            Activation::new(owner, i, values),
                            budget,
                            depth + 1,
                            suspend,
                        )?;
                        if self.pending() {
                            self.pending.push(Activation {
                                id,
                                h,
                                args,
                                pc,
                                stack,
                                locals,
                                calls,
                                wants_result: ret,
                            });
                            return Ok(Void);
                        }
                        r
                    } else {
                        if matches!(name()?.as_str(), "ticks" | "timer" | "lastclick") {
                            clock_reads += 1
                        }
                        self.builtin(m, name()?, &values)?
                    };
                    if ret {
                        stack.push(result)
                    }
                }
                0x64 => stack.push(
                    stack
                        .get(stack.len().checked_sub(arg + 1).context("peek underflow")?)
                        .context("peek")?
                        .clone(),
                ),
                0x65 => stack.truncate(stack.len().checked_sub(arg).context("pop underflow")?),
                _ => bail!("unsupported Lingo opcode {raw:#04x} at {at:#x}"),
            }
        }
        bail!("Lingo handler fell through")
    }
}
// The stack carries first/last pairs from the innermost selector
// outwards. Resolve lines, items, words, then characters in the narrowed span.
fn chunk(text: &str, selectors: [i32; 8]) -> Result<std::ops::Range<usize>> {
    chunk_with(text, selectors, ',')
}
fn chunk_with(text: &str, selectors: [i32; 8], delimiter: char) -> Result<std::ops::Range<usize>> {
    let mut range = 0..text.len();
    for unit in (0..4).rev() {
        let start = selectors[unit * 2];
        let end = selectors[unit * 2 + 1];
        if start == 0 && end == 0 {
            continue;
        }
        ensure!(
            start > 0 && (end == 0 || end >= start),
            "invalid chunk range"
        );
        let first = start as usize - 1;
        let last = start.max(end) as usize - 1;
        let source = &text[range.clone()];
        let mut from = source.len();
        let mut to = source.len();
        let mut count = 0;
        let mut take = |a, b| {
            if count == first {
                from = a
            }
            if count == last {
                to = b
            }
            count += 1;
        };
        match unit {
            0 => {
                for (i, c) in source.char_indices() {
                    take(i, i + c.len_utf8())
                }
            }
            1 => {
                let mut prev = None;
                for (i, c) in source.char_indices() {
                    if c.is_whitespace() {
                        if let Some(p) = prev.take() {
                            take(p, i)
                        }
                    } else {
                        prev.get_or_insert(i);
                    }
                }
                if let Some(p) = prev {
                    take(p, source.len())
                }
            }
            _ => {
                let mut pos = 0;
                for part in source.split(if unit == 2 { delimiter } else { '\r' }) {
                    take(pos, pos + part.len());
                    pos += part.len() + if unit == 2 { delimiter.len_utf8() } else { 1 };
                }
            }
        }
        range = range.start + from..range.start + to;
    }
    Ok(range)
}
fn binary(op: u8, l: Value, r: Value, windows: bool, lists: &Lists) -> Result<Value> {
    let flag = |v: bool| Int(v as i32);
    Ok(match op {
        4 => Int(l.int()?.wrapping_mul(r.int()?)),
        5 => {
            let numeric = |v: Value| match v {
                Text(s) => Ok(s.trim().parse::<i32>()?),
                _ => v.int(),
            };
            Int(numeric(l)?.wrapping_add(numeric(r)?))
        }
        6 => Int(l.int()?.wrapping_sub(r.int()?)),
        7 | 8 => {
            let d = r.int()?;
            ensure!(d != 0, "division by zero");
            Int(if op == 7 {
                l.int()?.wrapping_div(d)
            } else {
                l.int()?.wrapping_rem(d)
            })
        }
        10 | 11 => {
            let text = format!(
                "{}{}{}",
                l.text(lists),
                if op == 11 { " " } else { "" },
                r.text(lists)
            );
            ensure!(text.len() <= 8192, "Lingo string size");
            Text(text)
        }
        12..=17 => {
            let c = match (&l, &r) {
                (Text(a), Text(b)) | (Symbol(a), Symbol(b)) => {
                    order::compare(windows, matches!(op, 14 | 15), a, b)
                }
                _ => l.int()?.cmp(&r.int()?),
            };
            flag(match op {
                12 => c.is_lt(),
                13 => c.is_le(),
                14 => !c.is_eq(),
                15 => c.is_eq(),
                16 => c.is_gt(),
                _ => c.is_ge(),
            })
        }
        18 => flag(l.truth() && r.truth()),
        19 => flag(l.truth() || r.truth()),
        21 => flag(
            l.text(lists)
                .to_ascii_lowercase()
                .contains(&r.text(lists).to_ascii_lowercase()),
        ),
        22 => flag(
            l.text(lists)
                .to_ascii_lowercase()
                .starts_with(&r.text(lists).to_ascii_lowercase()),
        ),
        _ => bail!("unexpected binary opcode {op}"),
    })
}

// D4 FileIO write streams. Only a single virtual movie directory exists.
// A disposed stream becomes an atomic, client-scoped save write.
#[derive(Default, Serialize, Deserialize)]
pub struct OutputFiles {
    serial: u32,
    open: BTreeMap<u32, (String, Vec<u8>)>,
    #[serde(skip)]
    pub closed: BTreeMap<String, Vec<u8>>,
}
impl OutputFiles {
    fn legal(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= 128
            && !name.starts_with('.')
            && !name.contains(['/', ':', '\\'])
            && !name.chars().any(char::is_control)
    }
    fn valid(&self) -> bool {
        self.open.len() <= 8
            && self
                .open
                .iter()
                .all(|(id, (name, b))| *id <= self.serial && Self::legal(name) && b.len() <= 65536)
    }
    fn instance(&mut self) -> Result<Value> {
        self.serial = self.serial.checked_add(1).context("FileIO handle limit")?;
        Ok(File(self.serial))
    }
    fn create_leaf(&mut self, id: u32, path: &str) -> Result<Value> {
        let name = path.strip_prefix("Movie:").unwrap_or(path);
        ensure!(
            id > 0 && id <= self.serial && Self::legal(name),
            "invalid FileIO target"
        );
        ensure!(self.closed.len() < 8, "FileIO flush limit");
        self.closed.entry(name.to_owned()).or_default();
        Ok(Int(0))
    }
    fn open_leaf(&mut self, id: u32, path: &str) -> Result<Value> {
        let name = path.strip_prefix("Movie:").unwrap_or(path);
        ensure!(
            id > 0 && id <= self.serial && Self::legal(name),
            "invalid FileIO target"
        );
        ensure!(
            self.open.len() < 8 && !self.open.contains_key(&id),
            "FileIO stream limit or already open"
        );
        self.open.insert(id, (name.to_owned(), Vec::new()));
        Ok(Int(0))
    }
    fn create(&mut self, path: &str) -> Result<Value> {
        let name = path.strip_prefix("Movie:").unwrap_or(path);
        ensure!(Self::legal(name), "invalid FileIO leaf name");
        ensure!(self.open.len() < 8, "FileIO stream limit");
        self.serial = self.serial.checked_add(1).context("FileIO handle limit")?;
        self.open.insert(self.serial, (name.into(), vec![]));
        Ok(File(self.serial))
    }
    fn send(&mut self, id: u32, args: &[Value]) -> Result<Value> {
        match args {
            [Symbol(method), Text(s)] if method.eq_ignore_ascii_case("mwritestring") => {
                let (_, bytes) = self.open.get_mut(&id).context("closed FileIO stream")?;
                let (encoded, _, loss) = encoding_rs::MACINTOSH.encode(s);
                ensure!(
                    !loss && encoded.len() <= 65536 - bytes.len(),
                    "FileIO string encoding or size"
                );
                bytes.extend_from_slice(&encoded);
                Ok(Int(0))
            }
            [Symbol(method)] if method.eq_ignore_ascii_case("mdispose") => {
                ensure!(self.closed.len() < 8, "FileIO flush limit");
                let (path, data) = self.open.remove(&id).context("closed FileIO stream")?;
                self.closed.insert(path, data);
                Ok(Void)
            }
            _ => bail!("unsupported FileIO message"),
        }
    }
}
#[test]
fn fileio_dispose_and_path_confinement() -> Result<()> {
    let mut files = OutputFiles::default();
    for s in [
        "../a",
        "Movie:../a",
        "Movie:..",
        "C:\\Windows",
        "/etc/passwd",
        "Movie:tmp:x",
    ] {
        assert!(files.create(s).is_err())
    }
    let File(id) = files.create("Movie:trace.txt")? else {
        unreachable!()
    };
    files.send(id, &[Symbol("mwritestring".into()), Text("part 1".into())])?;
    assert!(files.closed.is_empty());
    files.send(id, &[Symbol("mdispose".into())])?;
    assert_eq!(files.closed["trace.txt"], b"part 1");
    assert!(files.send(id, &[Symbol("mdispose".into())]).is_err());
    Ok(())
}
