// SPDX-License-Identifier: MPL-2.0
//! What the objects of a game hold. Everything is read as the classes of the
//! original programs write it; `schema` tells their versions apart.
use crate::{shapes, third};
use anyhow::{Context, Result, bail, ensure};
use crysirror_formats_arc::rugp::{Class, Link, Model, Reader, Style};
use std::sync::Arc;

pub(crate) struct Classes;
pub(crate) type Read<'a> = Reader<'a, Classes>;
pub(crate) type Pointer = Link<Object>;
/// Left, top, width and height.
pub(crate) type Bounds = [i16; 4];

#[derive(Debug)]
pub(crate) enum Object {
    /// Nothing of it matters to the game but its name.
    Plain,
    Number(i32),
    Switch(bool),
    Text(String),
    /// `name="value";` or `name={value};`, one after the other.
    Table(String),
    Frame(Box<Frame>),
    /// The boxes of the screen, back to front, and what a window looks like.
    Screen { boxes: Vec<Pointer> },
    Process { talk: Pointer, start: Pointer },
    Edges { parts: Vec<Pointer>, inner: [i16; 4] },
    Script(Script),
    Orders(third::Script),
    Move(shapes::Move),
    Mesh(shapes::Mesh),
    Way(shapes::Way),
    Areas(Areas),
    Area(Area),
    Picture(Picture),
    /// A picture as a file of its own.
    File(Vec<u8>),
    Bytes(Vec<u8>),
    Media(Media),
    Fade(Fade),
    Reel(Vec<(u16, Pointer)>),
    /// Pictures of a box with their places, each before it waits.
    Sequence(Vec<(u16, [i16; 2], Pointer)>),
    Figure(Figure),
    Scenery(Scenery),
    Film(Film),
    /// A film as a script shows it.
    Showing { film: Pointer, sound: Pointer, size: [u16; 2] },
    /// Lines of text and pictures that go up over the screen.
    Roll(Roll),
    /// A sound of the third version, which needs what the program knows.
    Packed(Vec<u8>),
    Speaker(String),
    List(Vec<Pointer>),
    /// One picture of several that follow each other.
    Shot { time: u32, picture: Pointer },
    /// How it runs, and its times.
    Timer(Vec<i32>),
    Camera(Vec<f32>),
}

/// A box on the screen.
#[derive(Clone, Debug, Default)]
pub(crate) struct Frame {
    pub kind: Kind,
    pub style: u32,
    pub enabled: bool,
    /// Where it lies on the screen.
    pub place: Bounds,
    /// What it holds, within itself.
    pub body: Bounds,
    pub text: String,
    /// Its own flags; 0x10 takes the size of the picture in it.
    pub own: u32,
    /// Month, day and time of a clock.
    pub clock: Vec<Pointer>,
    pub edges: Pointer,
    pub gauge: Option<Gauge>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kind {
    #[default]
    Picture,
    /// The screen itself.
    Screen,
    Talk,
    Areas,
    Clock,
    /// Something in the room of a screen.
    Figure,
}

/// A picture that is packed.
#[derive(Clone, Debug)]
pub(crate) struct Picture {
    pub size: [u16; 2],
    /// The part that has pixels.
    pub part: [u16; 4],
    pub code: Code,
    pub data: Vec<u8>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Code {
    Mask,
    Opaque(u8),
    Transparent,
    Predicted([u8; 7], bool),
    /// Of the third version: how colours are packed, and whether some shows
    /// through.
    Followed([u8; 4], bool),
    /// Blocks of four pixels, and how many equal ones make a long run.
    Blocks([u8; 4], u16),
    /// Eight bits for each pixel, top to bottom.
    Gray,
    Raw,
}

/// A figure that may move in some places, or such a part of one.
#[derive(Clone, Debug)]
pub(crate) struct Figure {
    /// Pixels in the file.
    pub size: [u16; 2],
    /// How much larger it is shown than drawn, in 0x10000.
    pub scale: [u32; 2],
    /// Its size where it is shown.
    pub place: Bounds,
    pub packing: [u8; 4],
    /// How long each picture stays, or nothing for the usual time.
    pub time: u16,
    pub frames: Vec<Part>,
    pub marks: Vec<Mark>,
}
/// A picture of a figure: its first rows, the others are empty.
#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub rows: u16,
    /// 0 when it follows the others without end, 1 for eyes that close and 2
    /// for a mouth that speaks.
    pub kind: u32,
    pub data: Vec<u8>,
}
/// Something that is known of a figure, such as where it is held.
#[derive(Clone, Debug)]
pub(crate) struct Mark {
    pub name: u32,
    pub kind: u32,
    pub values: Vec<i32>,
}

/// A place: pictures one behind the other.
#[derive(Clone, Debug)]
pub(crate) struct Scenery {
    pub size: [u16; 2],
    pub kind: u16,
    pub layers: Vec<([i32; 3], Pointer)>,
}

/// A film: where each of its pictures lies in what follows.
#[derive(Clone, Debug)]
pub(crate) struct Film {
    pub size: [u16; 2],
    /// Pictures in a hundred seconds.
    pub rate: u16,
    pub frames: Vec<Frames>,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frames {
    /// It does not need the one before.
    pub whole: bool,
    pub at: u64,
    pub size: u32,
    pub code: FilmCode,
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum FilmCode {
    Blocks(crysirror_image::rip::blocks::Blocks),
    /// Four bits that tell how much of each pixel shows, the lower ones first.
    Shades,
}

/// Areas of a picture that can be chosen.
#[derive(Clone, Debug)]
pub(crate) struct Areas {
    /// Which area a pixel belongs to.
    pub map: Pointer,
    pub picture: Pointer,
    /// Each is an [`Area`].
    pub areas: Vec<Pointer>,
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Area {
    pub id: i32,
    /// As it is, when it cannot be chosen, under the pointer and pressed.
    pub looks: [Pointer; 4],
    pub name: String,
    pub flags: u8,
}

/// A change of the picture that takes some time.
#[derive(Clone, Debug)]
pub(crate) struct Fade {
    pub name: Arc<str>,
    pub flags: u16,
    /// Two that are drawn from and one that is drawn to.
    pub boxes: [Pointer; 3],
    pub places: [Bounds; 3],
    /// Time, from nothing to 0x100, and ratio, to 0x2000.
    pub curve: Vec<[u16; 2]>,
    /// What only this kind has, in the order of the file.
    pub more: Vec<i32>,
    /// A pattern that tells when each pixel changes.
    pub pattern: Pointer,
}

#[derive(Clone, Debug)]
pub(crate) enum Value {
    Number(i32),
    Text(String),
    Link(Pointer),
    /// What the function was called with, by its place.
    Argument(u32),
}
/// A script, still as the commands that it was compiled to.
#[derive(Debug, Default)]
pub(crate) struct Script {
    pub lines: Vec<Line>,
    /// Texts that can be counted as read.
    pub texts: u32,
}
#[derive(Debug)]
pub(crate) struct Line {
    pub command: Command,
    /// Where the next one lies in the memory of the original, by which jumps
    /// are written.
    pub next: u32,
    pub flags: u32,
}
#[derive(Debug)]
pub(crate) enum Command {
    Say { place: Pointer, text: String, voice: Pointer },
    Return,
    Jump(Pointer),
    Call(Pointer, Vec<Value>),
    Label(Pointer),
    Show { at: [i16; 2], now: bool, mode: u8, picture: Value, place: Value },
    Fade { fade: Pointer, time: u16, modal: bool, mode: u8, speed: Value },
    Send { to: Value, name: String, given: Given },
    Compute { from: Value, to: Value, label: Pointer, operation: u16, block: bool, other: u32 },
    Wait { media: Pointer, kind: i32, time: u32 },
    Play { sound: Pointer, operation: u8, modal: bool, more: [u16; 3] },
}
/// What a message is given: names and texts, and what takes their place.
#[derive(Debug, Default)]
pub(crate) struct Given {
    pub text: String,
    pub instead: Vec<(Arc<str>, Value)>,
}

#[derive(Debug)]
pub(crate) struct Media {
    pub music: bool,
    /// It starts over at its end.
    pub looped: bool,
    pub file: Pointer,
    /// The number of a track on the disc.
    pub track: Option<u32>,
}

/// Lines of text and pictures below each other.
#[derive(Debug)]
pub(crate) struct Roll {
    /// 0 is the middle, 1 left and 2 right.
    pub side: u32,
    pub ground: Option<u32>,
    /// The fonts of headings and of ordinary lines.
    pub fonts: [(String, i32); 2],
    pub colour: u32,
    pub place: [i32; 4],
    pub text: String,
    pub pictures: Vec<Pointer>,
}

/// What the instruments of a cockpit are drawn with.
#[derive(Clone, Debug, Default)]
pub(crate) struct Gauge {
    pub pictures: Vec<Pointer>,
    /// Where each of an array lies.
    pub places: Vec<[i32; 2]>,
    /// Digits as pictures, from small to large.
    pub digits: Pointer,
    pub mirrored: bool,
    /// Of what is good, of what is low, and of what lies under zero.
    pub colours: Vec<u32>,
}
impl Gauge {
    fn read(class: &Class, r: &mut Read) -> Result<Option<Self>> {
        let mut out = Self::default();
        match &*class.name {
            "CTWFGaugeBox" => {
                ensure!(r.u16()? == 0x12, "unknown instrument");
                out.pictures = many(5, || r.link())?;
                out.digits = r.link()?;
                out.colours = many(4, || r.u32())?;
            }
            "CTWFRemainderBox" => {
                ensure!(r.u16()? == 0x13, "unknown instrument");
                out.pictures.push(r.link()?);
                out.mirrored = r.u32()? & 1 != 0;
                out.digits = r.link()?;
                out.colours = many(4, || r.u32())?;
            }
            "CImageArrayPropertyBox" => {
                ensure!(r.u16()? == 0x11 && r.u32()? == 0 && r.u8()? == 2, "unknown instrument");
                let count = r.u32()?;
                ensure!(count < 256, "too many pictures");
                for _ in 0..count {
                    let own = if r.u8()? == 1 { r.link()? } else { None };
                    out.pictures.push(own);
                    out.places.push([r.i32()?, r.i32()?]);
                }
            }
            _ => return Ok(None),
        }
        Ok(Some(out))
    }
}

fn many<T>(count: usize, mut read: impl FnMut() -> Result<T>) -> Result<Vec<T>> {
    (0..count).map(|_| read()).collect()
}
fn bounds(r: &mut Read) -> Result<Bounds> {
    Ok([r.i16()?, r.i16()?, r.i16()?, r.i16()?])
}
fn numbers<const N: usize>(r: &mut Read, more: &mut Vec<i32>) -> Result<()> {
    for _ in 0..N {
        more.push(r.i16()?.into());
    }
    Ok(())
}
fn bytes<const N: usize>(r: &mut Read, more: &mut Vec<i32>) -> Result<()> {
    for _ in 0..N {
        more.push(r.u8()?.into());
    }
    Ok(())
}

/// The choices a text box starts with: none.
fn choices(r: &mut Read) -> Result<()> {
    let version = r.u8()?;
    if version >= 4 {
        r.bytes(6)?;
    }
    if version >= 5 {
        r.bytes(16)?;
    }
    ensure!(r.count()? == 0, "a text box that already has choices");
    Ok(())
}

/// The boxes within a box, outer ones before those they hold.
fn below(r: &mut Read, boxes: &mut Vec<Pointer>, depth: usize) -> Result<()> {
    ensure!(depth < 32, "boxes are nested too deep");
    loop {
        let flags = r.u8()?;
        if flags == 0 {
            return Ok(());
        }
        boxes.push(r.link()?);
        if flags & 1 != 0 {
            below(r, boxes, depth + 1)?;
        }
    }
}

impl Frame {
    fn read(class: &Class, kind: Kind, r: &mut Read) -> Result<Self> {
        let new = r.style.schema >= 0x10;
        let schema = class.schema;
        r.u32()?;
        let style = r.u32()?;
        let enabled = r.u8()? & 1 != 0;
        r.bytes(16)?;
        let place = bounds(r)?;
        r.bytes(16)?;
        let text = r.text()?;
        let held = r.count()?;
        many(held, || r.object())?;
        // Two half words that only matter while the program runs.
        r.u32()?;
        let own = r.u32()?;
        r.bytes(12)?;
        let body = bounds(r)?;
        r.u32()?;
        let mut out = Self { kind, style, enabled, place, body, text, own, ..Self::default() };
        if new && schema >= 4 {
            r.link()?;
        }
        if r.style.hidden && schema >= 0x10 {
            many(3, || r.link())?;
        }
        match kind {
            Kind::Talk if r.style.hidden => out.talk_look(schema, r)?,
            Kind::Screen | Kind::Picture | Kind::Areas | Kind::Figure if r.style.hidden => {
                r.u8()?;
                if schema >= 0x11 {
                    let version = r.u8()?;
                    let count = if version < 2 { 2 } else { 4 };
                    many(count, || r.f32())?;
                }
            }
            Kind::Talk if new => {
                let version = r.u32()?;
                ensure!((0x120..=0x122).contains(&version), "unknown text box {version:#x}");
                r.u16()?;
                r.u8()?;
                if version > 0x121 {
                    out.edges = r.link()?;
                }
            }
            Kind::Talk => {}
            Kind::Clock => {
                if new && schema >= 5 {
                    r.u8()?;
                }
                if schema >= 2 {
                    out.clock = many(3, || r.link())?;
                }
            }
            _ => {
                if new && schema >= 5 {
                    r.u8()?;
                }
                if schema < 3 {
                    r.link()?;
                }
            }
        }
        if kind == Kind::Screen {
            let held = r.count()?;
            many(held, || r.link())?;
            if r.style.hidden && schema >= 0xA {
                r.link()?;
            }
        }
        Ok(out)
    }
    /// What a text box has besides in the newest generation.
    fn talk_look(&mut self, schema: u16, r: &mut Read) -> Result<()> {
        let version = r.u32()?;
        ensure!((0x124..=0x126).contains(&version), "unknown text box {version:#x}");
        if version >= 0x126 {
            many(4, || r.f32())?;
        }
        r.u16()?;
        r.u8()?;
        self.edges = r.link()?;
        if version > 0x124 {
            (r.u8()?, r.u16()?, r.u32()?);
        }
        (r.link()?, r.u32()?);
        choices(r)?;
        if schema < 0xE {
            return Ok(());
        }
        let version = r.u8()?;
        r.u32()?;
        if version >= 3 {
            r.u32()?;
            let plain = version >= 6 && r.u8()? == 1;
            if !plain {
                r.link()?;
            }
            (r.u16()?, r.u32()?, r.u32()?);
            if version >= 5 {
                (r.u16()?, r.u16()?);
            }
            r.link()?;
            if r.u8()? != 0 {
                r.bytes(13)?;
                many(2, || r.link())?;
            }
        }
        if version >= 2 {
            r.bytes(3)?;
            bounds(r)?;
        }
        if version >= 4 {
            let version = r.u8()?;
            ensure!(version >= 4 && r.u8()? == 0, "a text box that already has resources");
            r.bytes(16)?;
            ensure!(r.count()? == 0, "a text box that already has resources");
        }
        Ok(())
    }
}

impl Picture {
    fn first(r: &mut Read) -> Result<Self> {
        r.u32()?;
        let at = [r.u16()?, r.u16()?];
        let size = [r.u16()?, r.u16()?];
        let part = [r.u16()?, r.u16()?];
        let flags = r.u32()?;
        let data = r.u32()? as usize;
        r.u32()?;
        let method = (flags >> 16) as u8;
        let code = match flags as u8 {
            1 => Code::Mask,
            2 => Code::Opaque(method),
            3 if method == 2 => Code::Transparent,
            _ => bail!("unknown kind of picture {flags:#x}"),
        };
        let part = if code == Code::Transparent { [at[0], at[1], part[0], part[1]] } else { [0, 0, size[0], size[1]] };
        Ok(Self { size, part, code, data: r.bytes(data)?.to_vec() })
    }
    fn second(schema: u16, r: &mut Read) -> Result<Self> {
        r.u32()?;
        let size = [r.u16()?, r.u16()?];
        let part = [r.u16()?, r.u16()?, r.u16()?, r.u16()?];
        let flags = r.u32()?;
        let packing = r.bytes(7)?.try_into()?;
        if schema >= 2 {
            r.link()?;
        }
        let data = r.u32()? as usize;
        r.u32()?;
        let code = Code::Predicted(packing, flags as u8 == 3);
        let part = if flags as u8 == 3 { part } else { [0, 0, size[0], size[1]] };
        Ok(Self { size, part, code, data: r.bytes(data)?.to_vec() })
    }
    fn third(followed: bool, r: &mut Read) -> Result<Self> {
        r.u32()?;
        let size = [r.u16()?, r.u16()?];
        let part = [r.u16()?, r.u16()?, r.u16()?, r.u16()?];
        let kind = r.u32()? as u8;
        ensure!(matches!(kind, 2 | 3), "unknown kind of picture {kind}");
        let packing: [u8; 4] = r.bytes(4)?.try_into()?;
        let mut code = if followed || packing[0] & 8 != 0 {
            Code::Followed(packing, kind == 3)
        } else {
            let [flags, b, g, red] = packing;
            Code::Predicted([0, flags & 1, 0, flags >> 1 & 1, b, g, red], kind == 3)
        };
        if followed {
            let method = r.u8()?;
            let long = r.u16()?;
            if method == 2 {
                code = Code::Blocks(packing, long);
            }
        }
        r.link()?;
        let data = r.u32()? as usize;
        r.bytes(8)?;
        let part = if kind == 3 { part } else { [0, 0, size[0], size[1]] };
        let own = Self { size, part, code, data: r.bytes(data)?.to_vec() };
        r.bytes(if followed { data.div_ceil(2) * 2 + 2 - data } else { 0 })?;
        Ok(own)
    }
    /// Pixels as they are: blue, green, red and how much shows, bottom to top.
    fn plain(schema: u16, r: &mut Read) -> Result<Self> {
        let kind = r.u32()?;
        ensure!(matches!(kind, 67 | 71), "unknown kind of picture {kind}");
        r.u32()?;
        let size = [r.u16()?, r.u16()?];
        if schema >= 2 {
            r.u32()?;
        }
        r.u32()?;
        if kind == 67 {
            r.u32()?;
        }
        Ok(Self { size, part: [0, 0, size[0], size[1]], code: Code::Raw, data: r.heap()?.to_vec() })
    }
}

impl Figure {
    fn read(r: &mut Read) -> Result<Self> {
        let version = r.u8()?;
        r.u8()?;
        ensure!(r.u16()? == 0, "unknown figure");
        let size = [r.u16()?, r.u16()?];
        let (mut count, mut time) = (1, 0);
        if version >= 4 {
            r.u8()?;
            count = r.u32()?;
            time = r.u16()?;
            r.u16()?;
        }
        ensure!(count < 1 << 12, "too many pictures in a figure");
        let first = r.u32()?;
        let scale = [first, if version >= 5 { r.u32()? } else { 0 }].map(|own| if own == 0 { first } else { own });
        r.bytes(16)?;
        let place = bounds(r)?;
        r.bytes(16)?;
        r.bytes(if version >= 2 { 4 } else { 0 } + if version >= 3 { 1 } else { 0 })?;
        let more = (r.u32()? as usize).saturating_sub(4);
        let mut marks = vec![];
        let known = Read::inside(r.bytes(more)?, r.style);
        if more >= 4 {
            let mut r = known;
            for _ in 0..r.u32()? {
                let name = r.u32()?;
                let size = r.u32()? as usize;
                ensure!((12..256).contains(&size) && size % 4 == 0, "unknown mark of a figure");
                let kind = r.u32()?;
                marks.push(Mark { name, kind, values: many(size / 4 - 3, || r.i32())? });
            }
        }
        let packing = r.bytes(4)?.try_into()?;
        ensure!(version >= 4, "unknown version {version} of a figure");
        r.u32()?;
        let heads = many(count as usize, || {
            let (_, size, kind) = (r.u32()?, r.u32()? as usize, r.u32()?);
            let mut rows = u16::MAX;
            if version >= 6 {
                r.u32()?;
                rows = r.u16()?;
                r.bytes(2)?;
            }
            r.u32()?;
            Ok((size, kind, rows))
        })?;
        let mut frames = vec![];
        for (data, kind, rows) in heads {
            frames.push(Part { rows: rows.min(size[1]), kind, data: r.bytes(data)?.to_vec() });
            r.bytes(data.div_ceil(2) * 2 + 4 - data)?;
        }
        Ok(Self { size, scale, place, packing, time, frames, marks })
    }
}

impl Scenery {
    fn read(schema: u16, r: &mut Read) -> Result<Self> {
        ensure!(schema >= 5, "unknown version {schema} of a place");
        r.declared("Cr6Ti")?;
        r.u16()?;
        let size = [r.u16()?, r.u16()?];
        let kind = r.u16()?;
        r.bytes(18)?;
        let flags = r.u32()?;
        r.bytes(2 * [2, 4, 8].iter().zip([3, 6, 1]).filter(|(bit, _)| flags & *bit != 0).map(|(_, n)| n).sum::<usize>())?;
        let layers = many(r.count()?, || Ok(([r.i32()?, r.i32()?, r.i32()?], r.link()?)))?;
        r.bytes(r.left())?;
        Ok(Self { size, kind, layers })
    }
}

impl Film {
    fn read(r: &mut Read) -> Result<Self> {
        let version = r.u16()?;
        ensure!(version == 1, "unknown version {version} of a film");
        r.bytes(6)?;
        let size = [r.u16()?, r.u16()?];
        r.u32()?;
        let rate = r.u16()?;
        r.u32()?;
        let mut frames = many(r.count()?, || {
            let whole = r.u8()? & 1 != 0;
            let at = u64::from(r.u32()?);
            r.u16()?;
            let kind = r.u16()?;
            let depth = [kind & 7, kind >> 3 & 7, kind >> 6 & 7].map(|bits| bits as u8 + 1);
            let code = match (kind >> 10 & 7, kind & 0x200 != 0) {
                (1, false) => FilmCode::Blocks(crysirror_image::rip::blocks::Blocks { depth, long: r.u16()? }),
                (4, true) => FilmCode::Shades,
                other => bail!("unknown kind of film {other:?}"),
            };
            Ok(Frames { whole, at, size: r.u32()?, code })
        })?;
        for own in &mut frames {
            own.at += r.at() as u64;
        }
        let end = frames.iter().map(|own| own.at + u64::from(own.size)).max().unwrap_or(0) as usize;
        // Of a long one only the beginning is read.
        ensure!(end >= r.at() + r.left(), "a film ends early");
        r.bytes(r.left())?;
        Ok(Self { size, rate, frames })
    }
}

impl Areas {
    fn read(r: &mut Read) -> Result<Self> {
        let count = r.u32()? as usize;
        ensure!(count < 1 << 16, "too many areas");
        let map = r.link()?;
        let picture = r.link()?;
        let held = r.count()?;
        ensure!(held <= count, "more areas than there are");
        let areas = many(held, || r.object())?;
        r.bytes(12)?;
        r.heap()?;
        Ok(Self { map, picture, areas })
    }
}

impl Fade {
    fn base(name: &Arc<str>, schema: u16, r: &mut Read) -> Result<Self> {
        let count = r.u16()?;
        let flags = r.u16()?;
        let boxes = [r.link()?, r.link()?, r.link()?];
        let places = [bounds(r)?, bounds(r)?, bounds(r)?];
        // Older ones count to 256 only.
        let old = r.style.schema < 0x10 || schema <= 2;
        let curve = many(count.into(), || {
            let (at, value) = (r.u16()?, r.u16()?);
            Ok([at, if old { value.wrapping_mul(32) } else { value }])
        })?;
        Ok(Self { name: name.clone(), flags, boxes, places, curve, more: vec![], pattern: None })
    }
    fn read(class: &Class, r: &mut Read) -> Result<Self> {
        let schema = class.schema;
        let mut more = vec![];
        let more = &mut more;
        let mut late = false;
        let mut pattern = None;
        match &class.name["CFade".len()..] {
            "Carten" => {
                numbers::<2>(r, more)?;
                bytes::<2>(r, more)?;
                late = true;
            }
            "Pattern" => {
                pattern = r.link()?;
                numbers::<2>(r, more)?;
                more.push(r.i32()?);
                late = true;
            }
            "SdtCircleRaster" => {
                numbers::<4>(r, more)?;
                bytes::<3>(r, more)?;
                numbers::<2>(r, more)?;
                late = true;
            }
            "VertScrollStretch" => {
                numbers::<6>(r, more)?;
                late = true;
            }
            _ => {}
        }
        let mut out = Self::base(&class.name, schema, r)?;
        out.pattern = pattern;
        if late || r.style.schema < 0x10 {
            out.more = std::mem::take(more);
            return Ok(out);
        }
        let xs = |r: &mut Read, more: &mut Vec<i32>| -> Result<()> {
            if schema >= 7 {
                bytes::<2>(r, more)?;
                numbers::<1>(r, more)?;
                if schema >= 9 {
                    return numbers::<1>(r, more);
                }
                more.push(0x2000);
                return Ok(());
            }
            more.extend([0, 0, 0, 0x2000]);
            Ok(())
        };
        let raster = |r: &mut Read, more: &mut Vec<i32>| -> Result<()> {
            xs(r, more)?;
            numbers::<4>(r, more)?;
            bytes::<3>(r, more)?;
            if (4..=5).contains(&schema) {
                more[1] = r.u8()?.into();
                more[2] = r.i16()?.into();
            }
            Ok(())
        };
        match &class.name["CFade".len()..] {
            "Override" => numbers::<2>(r, more)?,
            "MulRotate" => {
                numbers::<2>(r, more)?;
                more.push(r.i32()?);
                numbers::<1>(r, more)?;
                bytes::<2>(r, more)?;
            }
            "OrsdtRatio" => {
                bytes::<2>(r, more)?;
                numbers::<1>(r, more)?;
            }
            name if name == "XsRaster" || name.starts_with("XsHRaster") || name.starts_with("XsSqrRaster") => {
                raster(r, more)?;
            }
            "XsCircleRaster" => {
                raster(r, more)?;
                numbers::<2>(r, more)?;
            }
            "XsRasterNoize" => {
                raster(r, more)?;
                numbers::<3>(r, more)?;
            }
            "XsSrcRotate" => {
                xs(r, more)?;
                numbers::<8>(r, more)?;
                bytes::<2>(r, more)?;
            }
            "XsOverStretchAnti" => {
                xs(r, more)?;
                numbers::<12>(r, more)?;
            }
            "HSV" => numbers::<13>(r, more)?,
            "MergeColor" | "MergeWhite" if schema >= 0xC => more.push(r.i32()?),
            "TelevisionWipe" => bytes::<1>(r, more)?,
            "Stretch" | "StretchAnti" | "SdtSpriteStretch" if schema < 0xB => {
                numbers::<4>(r, more)?;
                if schema >= 2 {
                    numbers::<4>(r, more)?;
                }
            }
            "Stretch" | "StretchAnti" | "SdtSpriteStretch" => {
                numbers::<8>(r, more)?;
                bytes::<1>(r, more)?;
            }
            "QubeStretchAnti" => {
                numbers::<8>(r, more)?;
                if schema >= 0xB {
                    r.u8()?;
                }
                numbers::<13>(r, more)?;
                bytes::<1>(r, more)?;
            }
            "OverStretchAnti" => {
                numbers::<8>(r, more)?;
                if schema >= 0xB {
                    r.u8()?;
                }
                numbers::<1>(r, more)?;
                if schema < 5 {
                    r.i16()?;
                }
                numbers::<3>(r, more)?;
            }
            "FreeStretch" => numbers::<8>(r, more)?,
            name if name.starts_with("Xs") => xs(r, more)?,
            _ => {}
        }
        out.more = std::mem::take(more);
        Ok(out)
    }
}

fn value(r: &mut Read) -> Result<Value> {
    let tag = r.i32()?;
    Ok(match tag & 3 {
        0 => Value::Link(r.link()?),
        1 => Value::Text(r.text()?),
        2 => Value::Number(tag >> 2),
        _ => {
            ensure!(r.u32()? == 311, "unknown kind of variable");
            Value::Argument(r.u32()?)
        }
    })
}

impl Command {
    fn read(class: &Class, r: &mut Read) -> Result<Self> {
        let schema = class.schema;
        // The first version wrote no numbers and links as one type.
        let first = r.style.schema < 0x10;
        let old = |r: &mut Read| if schema >= 2 && !first { value(r) } else { Ok(Value::Link(r.link()?)) };
        Ok(match &class.name["CVm".len()..] {
            "Msg" => Self::Say {
                place: r.link()?,
                text: r.text()?,
                voice: if first {
                    r.u32()?;
                    None
                } else {
                    r.link()?
                },
            },
            "Return" | "Ret" => Self::Return,
            "Jump" => Self::Jump(r.link()?),
            "Label" => Self::Label(r.link()?),
            "Call" => {
                let to = r.link()?;
                let count = if schema < 7 { 2 } else { r.u16()?.into() };
                Self::Call(to, many(count, || value(r))?)
            }
            "Image" => Self::Show {
                at: [r.i16()?, r.i16()?],
                now: r.u8()? != 0,
                mode: if schema >= 5 && !first { r.u8()? } else { 0 },
                picture: old(r)?,
                place: old(r)?,
            },
            "Blt" => Self::Fade {
                fade: r.object()?,
                time: r.u16()?,
                modal: r.u8()? != 0,
                mode: if schema >= 10 && !first { r.u8()? } else { 0 },
                speed: if schema >= 2 && !first { value(r)? } else { Value::Number(0) },
            },
            "GenericMsg" => {
                let to = Value::Link(r.link()?);
                let name = r.text()?;
                let mut given = Given { text: r.text()?, instead: vec![] };
                if schema >= 9 && !first {
                    r.u16()?;
                    let count = r.count()?;
                    given.instead = many(count, || Ok((r.member()?, value(r)?)))?;
                }
                Self::Send { to, name, given }
            }
            "FlagOp" if schema >= 9 && !first => Self::Compute {
                from: value(r)?,
                to: value(r)?,
                label: r.link()?,
                operation: r.u16()?,
                block: r.u8()? != 0,
                other: r.u32()?,
            },
            "FlagOp" => {
                let (from, to, label) = (r.link()?, r.link()?, r.link()?);
                let number = r.i32()?;
                let operation = r.u16()?;
                let from = if r.u8()? != 0 { Value::Link(from) } else { Value::Number(number) };
                let (block, other) = (r.u8()? != 0, r.u32()?);
                Self::Compute { from, to: Value::Link(to), label, operation, block, other }
            }
            "Sync" => Self::Wait { media: r.link()?, kind: r.i32()?, time: r.u32()? },
            "Sound" => Self::Play {
                sound: r.link()?,
                operation: if schema > 6 && !first { r.u8()? } else { r.u16()? as u8 },
                modal: r.u8()? != 0,
                more: if schema > 6 && !first { [r.u16()?, r.u16()?, r.u16()?] } else { [0; 3] },
            },
            _ => bail!("unknown command {} of version {schema}", class.name),
        })
    }
}

impl Script {
    fn read(schema: u16, r: &mut Read) -> Result<Self> {
        if schema >= 3 {
            ensure!(r.u16()? == 16, "unknown script");
            r.bytes(3)?;
        }
        let data = r.heap()?;
        if data.is_empty() {
            return Ok(Self::default());
        }
        let mut r = Read::inside(data, r.style);
        // The room it takes in the original, behind a mark in newer ones.
        let version = if r.u32()? == 0xFFFF_0000 { (r.u32()?, r.u32()?).0 } else { 0 };
        let count = r.u32()? as usize;
        let texts = if version >= 0x11 { r.u32()? } else { 0 };
        let mut lines = vec![];
        for _ in 0..count {
            let class = r.class()?;
            let new = class.schema >= 6 && r.style.schema >= 0x10;
            let (next, flags) = if new { (r.u32()?, r.u32()?) } else { (0, 0) };
            let command = Command::read(&class, &mut r).with_context(|| format!("line {}", lines.len()))?;
            let next = if new { next } else { r.u32()? };
            lines.push(Line { command, next, flags });
        }
        ensure!(r.left() == 0, "a script goes on after its end");
        Ok(Self { lines, texts })
    }
}

impl Model for Classes {
    type Object = Object;
    fn read(class: &Class, r: &mut Read) -> Result<Object> {
        let schema = class.schema;
        Ok(match &*class.name {
            "CInt" => Object::Number(r.i32()?),
            "CIntDefaultSaveLoad" => {
                let own = r.i32()?;
                // The original does not read what comes after it.
                r.bytes(r.left())?;
                Object::Number(own)
            }
            "CBool" => Object::Switch(r.u8()? != 0),
            "CStrObj" => Object::Text(r.text()?),
            "CStdb" => Object::Table(r.text()?),
            "CRsa" if r.style.hidden => Object::Orders(third::Script::read(r)?),
            "CRsa" => Object::Script(Script::read(schema, r)?),
            "CRbx" => Object::Areas(Areas::read(r)?),
            "CImgSel" => {
                r.u32()?;
                let id = r.i32()?;
                r.u32()?;
                let looks = [r.link()?, r.link()?, r.link()?, r.link()?];
                Object::Area(Area { id, looks, name: r.text()?, flags: r.u16()? as u8 })
            }
            "CRip" => Object::Picture(Picture::first(r)?),
            "CRip007" => Object::Picture(Picture::second(schema, r)?),
            "Cr6Ti" => Object::Picture(Picture::third(true, r)?),
            "CRip008" if schema >= 3 => Object::Picture(Picture::third(false, r)?),
            "Cr8CT" => {
                ensure!(r.u8()? == 2, "unknown mask");
                let size = [r.u16()?, r.u16()?];
                let data = r.u32()? as usize;
                Object::Picture(Picture { size, part: [0, 0, size[0], size[1]], code: Code::Gray, data: r.bytes(data)?.to_vec() })
            }
            "CBg2d" => Object::Scenery(Scenery::read(schema, r)?),
            "CRsi" => Object::Film(Film::read(r)?),
            "CCharVoiceRegistOb" => Object::Speaker((r.text()?, r.u32()?).0),
            "CS5i" => Object::Picture(Picture::plain(schema, r)?),
            "CBmp" => Object::File(r.bytes(r.left())?.to_vec()),
            "CWave" | "CrelicHicompAudio" | "CSinpleBinary" | "CMmm" => Object::Bytes(r.bytes(r.left())?.to_vec()),
            "CPmBgm" | "CPmEffect" | "CPmSound" if r.style.hidden => {
                let looped = r.u16()? & 1 != 0;
                ensure!(r.u16()? & 3 == 0, "a sound of several parts");
                let file = r.link()?;
                let track = r.text()?.trim().parse().ok();
                r.bytes(4)?;
                Object::Media(Media { music: &*class.name == "CPmBgm", looped, file, track })
            }
            "CPmVideoRef" => {
                ensure!(schema >= 5, "unknown version {schema} of a film");
                let part = |r: &mut Read| match r.u32()? {
                    2 => Ok(None),
                    own if own & 3 == 0 && own != 4 => r.link(),
                    other => bail!("unknown source {other:#x} of a film"),
                };
                let film = part(r)?;
                part(r)?;
                let sound = r.link()?;
                let mut size = [0; 2];
                if r.u32()? != 0 {
                    size = [r.u16()?, r.u16()?];
                    r.bytes(32)?;
                }
                r.bytes(12)?;
                r.bytes(20)?;
                Object::Showing { film, sound, size }
            }
            "CLayoutTextImg" => {
                let version = r.u16()?;
                let side = r.u32()? & 15;
                let clear = r.u32()? != 0;
                let ground = r.u32()?;
                let mut fonts = [(String::new(), 17), (String::new(), 14)];
                if version >= 2 {
                    let names = [r.text()?, r.text()?];
                    fonts = [(names[0].clone(), r.i32()?), (names[1].clone(), r.i32()?)];
                }
                r.u32()?;
                let colour = r.u32()?;
                let place = [r.i32()?, r.i32()?, r.i32()?, r.i32()?];
                r.u32()?;
                let text = r.text()?;
                ensure!(r.u8()? == 1, "unknown list");
                r.kind()?;
                let pictures = many(r.count()?, || r.link())?;
                Object::Roll(Roll { side, ground: (!clear).then_some(ground), fonts, colour, place, text, pictures })
            }
            "CBasicArray" => {
                ensure!(r.u8()? == 1, "unknown list");
                let kind = r.kind()?;
                ensure!(kind.name.starts_with('*'), "a list of {}", kind.name);
                Object::List(many(r.count()?, || r.link())?)
            }
            "CImageAnimFrameInfo" => {
                r.bytes(20)?;
                let time = r.u32()?;
                r.bytes(8)?;
                Object::Shot { time, picture: if r.u8()? == 1 { r.link()? } else { None } }
            }
            "CSceneTimer" => {
                ensure!(r.u8()? == 3, "unknown timer");
                r.text()?;
                Object::Timer(many(9, || r.i32())?)
            }
            "CNormalCamera" => {
                ensure!(schema == 3, "unknown camera");
                let place = many(7, || r.f32())?;
                r.bytes(8)?;
                Object::Camera(place)
            }
            "CPmBgm" | "CPmEffect" | "CPmSound" => {
                let looped = r.u16()? & 1 != 0;
                let file = r.link()?;
                let track = r.text()?.trim().parse().ok();
                r.u16()?;
                let music = &*class.name == "CPmBgm";
                Object::Media(Media { music, looped, file, track })
            }
            "CBoxOcean" if r.style.hidden => {
                ensure!(schema == 8, "unknown screen");
                let mut boxes = vec![r.link()?];
                r.bytes(16)?;
                many(33, || r.link())?;
                many(32, || r.text())?;
                r.link()?;
                if boxes[0].is_some() {
                    below(r, &mut boxes, 0)?;
                    r.link()?;
                }
                Object::Screen { boxes }
            }
            "CBoxOcean" => {
                if r.style.schema >= 0x10 {
                    r.link()?;
                }
                let screen = if r.style.schema >= 0x10 { vec![] } else { vec![r.link()?] };
                let mut boxes = screen;
                boxes.extend(many(32, || r.link())?);
                if schema >= 2 {
                    many(3, || r.link())?;
                }
                Object::Screen { boxes }
            }
            "CProcessOcean" => {
                let version = r.u32()?;
                let talk = r.link()?;
                r.link()?;
                let start = r.link()?;
                if r.style.schema >= 0x10 {
                    r.link()?;
                }
                if r.style.hidden {
                    many((version as usize).clamp(32, 35) - 32, || r.link())?;
                }
                Object::Process { talk, start }
            }
            "CFrameImage" => {
                let parts = many(8, || r.link())?;
                r.bytes(16)?;
                let inner = bounds(r)?;
                r.bytes(8)?;
                Object::Edges { parts, inner }
            }
            "CBaq" => {
                ensure!(r.u32()? == 0x7161_6272, "unknown reel");
                let count = r.u32()? as usize;
                ensure!(count < 1 << 16, "too many pictures in a reel");
                Object::Reel(many(count, || Ok((r.u16()?, r.link()?)))?)
            }
            "CSequence" => {
                r.bytes(4)?;
                let count = r.u32()? as usize;
                ensure!(count < 1 << 16, "too many steps in a sequence");
                r.u32()?;
                let mut out = vec![];
                for _ in 0..count {
                    let kind = r.kind()?;
                    let [own, _] = [r.u8()?, r.u8()?];
                    let time = r.u16()?;
                    match &*kind.name {
                        "CSeqGenericLoadSbm" => out.push((time, [r.i16()?, r.i16()?], r.link()?)),
                        // The last one only says that it begins again.
                        _ if own == 1 => {}
                        other => bail!("unknown step {other} in a sequence"),
                    }
                }
                Object::Sequence(out)
            }
            "CPostureMoment" if r.style.hidden => Object::Move(shapes::Move::read(schema, r)?),
            "CDcAgesModelQsT" if r.style.hidden => Object::Mesh(shapes::Mesh::read(schema, r)?),
            "CMoveAcsOngen" if r.style.hidden => {
                let way = shapes::Way::read(schema, r)?;
                // Many go on with 27 bytes that the original never reads.
                if r.left() == 27 {
                    r.bytes(27)?;
                }
                Object::Way(way)
            }
            "CImgBox" => Object::Frame(Frame::read(class, Kind::Picture, r)?.into()),
            "CFrameBuffer" => Object::Frame(Frame::read(class, Kind::Screen, r)?.into()),
            "CImgAreaBox" => Object::Frame(Frame::read(class, Kind::Areas, r)?.into()),
            "CMsgSelBox" | "CMessBox" => Object::Frame(Frame::read(class, Kind::Talk, r)?.into()),
            "CDateBox" => Object::Frame(Frame::read(class, Kind::Clock, r)?.into()),
            "CCharBox2" | "CTWFGaugeBox" | "CTWFRemainderBox" | "CImageArrayPropertyBox" if r.style.hidden => {
                let mut own = Frame::read(class, Kind::Figure, r)?;
                r.link()?;
                r.bytes(8)?;
                ensure!(r.u8()? == 2, "unknown figure box");
                r.bytes(15)?;
                own.gauge = Gauge::read(class, r)?;
                Object::Frame(own.into())
            }
            name if name.starts_with("CFade") => Object::Fade(Fade::read(class, r)?),
            _ => {
                ensure!(!r.nested(), "how long a {} of version {schema} is, is not known", class.name);
                r.bytes(r.left())?;
                Object::Plain
            }
        })
    }
}

/// Reads all of an object that has a stream of its own.
pub(crate) fn load(data: &[u8], class: &Class, own: crysirror_formats_arc::rugp::Refer<Object>, style: Style) -> Result<(Object, usize)> {
    if matches!(&*class.name, "CrelicHicompAudio" | "CIcon") {
        // These have no head and lie there as files.
        return Ok((Object::Bytes(data.to_vec()), 0));
    }
    if &*class.name == "COptimizedObs" {
        return Ok((Object::Packed(data.to_vec()), 0));
    }
    if &*class.name == "CAC7Ti" {
        let mut reader = Read::inside(data, style);
        let object = Object::Figure(Figure::read(&mut reader)?);
        return Ok((object, reader.left()));
    }
    let (class, mut reader) = crysirror_formats_arc::rugp::open::<Classes>(data, class, own, style)?;
    let object = Classes::read(&class, &mut reader).with_context(|| format!("{} {}", class.name, class.schema))?;
    Ok((object, reader.left()))
}
